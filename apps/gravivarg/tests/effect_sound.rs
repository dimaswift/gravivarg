//! What the workshop sounds like, in numbers, since a test cannot listen (docs/systems/effect.md,
//! "Content" and "Measured"). Every effect of `tables/effects.json` rendered through the real
//! path (emit, a frame, `audio.render_offline`); real scenes built through the API (drops,
//! slow hits, rolling, machines, heaps); the point play with the workshop's listener.
//! Runs natively (`cargo test -p gravivarg --test effect_sound`) and as wasm under node
//! (`cargo wtest -p gravivarg --test effect_sound`).
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::path::PathBuf;

const DT: f64 = 1.0 / 60.0;
/// The workshop's gravity, m/s² (docs/systems/effect.md: "gravity 0.981 m/s²").
const G: f32 = 0.981;
/// `impact.full_energy` of the shipped table, joules.
const FULL_ENERGY: f32 = 0.006;
/// The speed a physics step of the workshop (480 a second) must take from a part for the
/// force to reach its threshold of 3.5 weights at 9.81 m/s², m/s.
const THRESHOLD_SPEED: f32 = 3.5 * 9.81 / 480.0;

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn engine(scene: Option<&str>) -> Engine {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=off"].iter().map(|s| s.to_string()).collect();
    args.push(format!("--packages={}", packages().display()));
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0);
    e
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

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn spawn_forced(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "force": true}))["entity"])
}

fn stats(app: &mut App) -> Value {
    call(app, "effect.stats", json!({}))
}

/// The number of the last burst so far.
fn last(app: &mut App) -> u64 {
    u(&call(app, "effect.recent", json!({"limit": 1}))["next"])
}

fn bursts_after(app: &mut App, after: u64) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256, "after": after}))["bursts"].as_array().unwrap().clone()
}

/// One frame of a paused engine: the sounds of the waiting bursts are started.
fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

/// `ticks` ticks, a frame after each.
fn play(e: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        step(&mut e.app, 1);
        frame(e);
    }
}

fn awake(app: &mut App) -> u64 {
    u(&call(app, "physics.stats", json!({}))["awake"])
}

fn pos_of(app: &App, e: Entity) -> [f32; 2] {
    app.world.get::<Transform2D>(e).unwrap().pos
}

fn mass_of(app: &mut App, e: Entity) -> f32 {
    f(&call(app, "body.info", json!({"entity": e}))["mass"])
}

/// The workshop after its start (the kits have settled), saved in the snapshot slot "rest".
fn workshop() -> Engine {
    let mut e = engine(None);
    step(&mut e.app, 120);
    assert_eq!(awake(&mut e.app), 0);
    call(&mut e.app, "snapshot.save", json!({"slot": "rest"}));
    e
}

/// Back to the settled workshop: the world, an empty effect pool, a silent mixer.
fn reset(e: &mut Engine) {
    call(&mut e.app, "snapshot.load", json!({"slot": "rest"}));
    call(&mut e.app, "audio.stop", json!({"all": true}));
    call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
}

// ------------------------------------------------------------------------------------ measuring sound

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

/// What the mixer plays in the next `seconds`, mono: the samples and the reply.
fn render(app: &mut App, seconds: f64) -> (Vec<f32>, Value) {
    let r = call(app, "audio.render_offline", json!({"seconds": seconds, "channels": 1, "wav": true}));
    let wav = gv_audio::sound::decode_wav(&base64(s(&r["wav_base64"]))).unwrap();
    assert_eq!(wav.channels, 1);
    (wav.samples, r)
}

/// The same in stereo: (left, right) and the reply.
fn render_lr(app: &mut App, seconds: f64) -> (Vec<f32>, Vec<f32>, Value) {
    let r = call(app, "audio.render_offline", json!({"seconds": seconds, "channels": 2, "wav": true}));
    let wav = gv_audio::sound::decode_wav(&base64(s(&r["wav_base64"]))).unwrap();
    assert_eq!(wav.channels, 2);
    let l = wav.samples.iter().step_by(2).copied().collect();
    let r_ = wav.samples.iter().skip(1).step_by(2).copied().collect();
    (l, r_, r)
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
    ((0..=n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), 48_000.0 / n as f64)
}

/// A sound in numbers, as tests/effect.rs measures it: the seconds until it has fallen under
/// 1 % of its peak for good, its rms over that time, its spectral centroid (Hz).
#[derive(Debug, Clone, Copy)]
struct Heard {
    seconds: f64,
    rms: f64,
    centroid: f64,
}

fn heard(x: &[f32]) -> Heard {
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let end = x.iter().rposition(|v| v.abs() > peak * 0.01).map_or(0, |i| i + 1);
    let body = &x[..end];
    let rms = rms_of(body);
    let (p, hz) = power_spectrum(body);
    let total: f64 = p.iter().sum::<f64>().max(1e-30);
    let centroid = p.iter().enumerate().map(|(k, v)| k as f64 * hz * v).sum::<f64>() / total;
    Heard { seconds: end as f64 / 48_000.0, rms, centroid }
}

/// One variant of a shipped effect as an effect of its own, with the shipped volume, pitch and
/// bus and no jitter (`effect.define`), so a burst of it plays exactly that variant.
fn single(app: &mut App, effect: &str, variant: usize) -> String {
    let info = call(app, "effect.info", json!({"name": effect}));
    let sound = &info["sound"];
    let name = format!("ear_{effect}_{variant}");
    let one = json!({"ref": sound["ref"][variant], "volume": sound["volume"], "pitch": sound["pitch"], "bus": sound["bus"]});
    call(app, "effect.define", json!({"name": name, "sound": one}));
    name
}

/// What a burst of `effect` at the listener sounds like: emit, a frame, 2 s of the offline
/// mixer. Returns the measured sound, the reply's exact peak and rms over the 2 s, the samples
/// that clipped and the samples.
fn hear(e: &mut Engine, effect: &str, strength: f32, pitch: f32, at: [f32; 2]) -> (Heard, f32, f64, u64, Vec<f32>) {
    call(&mut e.app, "audio.stop", json!({"all": true}));
    call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
    let from = last(&mut e.app);
    call(&mut e.app, "effect.emit", json!({"effect": effect, "pos": at, "strength": strength, "pitch": pitch}));
    frame(e);
    let b = bursts_after(&mut e.app, from);
    assert_eq!((b.len(), s(&b[0]["outcome"])), (1, "played"), "{b:?}");
    let (x, r) = render(&mut e.app, 2.0);
    assert_eq!(r["voices_after"], 0, "{effect} at pitch {pitch} is longer than 2 s");
    (heard(&x), f(&r["peak"]), r["rms"].as_f64().unwrap(), u(&r["clipped"]), x)
}

// ------------------------------------------------------------------------------------ (2) the effects

const STRENGTHS: [f32; 4] = [0.05, 0.2, 0.5, 1.0];
const PITCHES: [f32; 3] = [0.5, 1.0, 2.0];

/// docs/systems/effect.md, "Levels": (effect, volume, peak at strength 0.2 / 0.5 / 1 of the
/// first variant, peak over the variants, rms, length s, centroid Hz).
#[allow(clippy::type_complexity)]
const DOC_LEVELS: [(&str, f32, [f32; 3], [f32; 2], [f32; 2], [f32; 2], [f32; 2]); 23] = [
    ("impact_metal", 0.28, [0.038, 0.094, 0.188], [0.188, 0.210], [0.032, 0.035], [0.33, 0.42], [695.0, 831.0]),
    ("impact_metal_bright", 0.3, [0.039, 0.097, 0.195], [0.190, 0.202], [0.028, 0.029], [0.26, 0.30], [1434.0, 1719.0]),
    ("impact_plastic", 0.42, [0.040, 0.101, 0.202], [0.141, 0.202], [0.032, 0.041], [0.08, 0.09], [445.0, 513.0]),
    ("impact_rubber", 0.3, [0.042, 0.104, 0.208], [0.197, 0.211], [0.047, 0.050], [0.21, 0.25], [133.0, 156.0]),
    ("impact_wood", 0.38, [0.041, 0.103, 0.207], [0.187, 0.207], [0.041, 0.046], [0.16, 0.20], [269.0, 301.0]),
    ("impact_glass", 0.37, [0.040, 0.101, 0.202], [0.181, 0.206], [0.026, 0.027], [0.12, 0.15], [4026.0, 4622.0]),
    ("destroy_metal", 0.5, [0.052, 0.131, 0.262], [0.261, 0.270], [0.060, 0.060], [0.30, 0.34], [467.0, 538.0]),
    ("destroy_plastic", 0.5, [0.068, 0.169, 0.338], [0.336, 0.348], [0.052, 0.053], [0.08, 0.09], [2051.0, 2303.0]),
    ("destroy_rubber", 0.5, [0.061, 0.152, 0.304], [0.291, 0.317], [0.070, 0.075], [0.26, 0.30], [173.0, 207.0]),
    ("destroy_wood", 0.5, [0.076, 0.189, 0.379], [0.362, 0.379], [0.050, 0.051], [0.18, 0.22], [1097.0, 1223.0]),
    ("destroy_glass", 0.5, [0.072, 0.180, 0.360], [0.360, 0.361], [0.042, 0.052], [0.45, 0.53], [5507.0, 5999.0]),
    ("break", 0.7, [0.0793, 0.1983, 0.3967], [0.3929, 0.3988], [0.0939, 0.0946], [0.159, 0.176], [709.0, 819.0]),
    ("break_weld", 0.6, [0.0671, 0.1678, 0.3357], [0.3357, 0.3477], [0.0696, 0.0700], [0.250, 0.285], [918.0, 1049.0]),
    ("break_screw", 0.66, [0.0683, 0.1707, 0.3415], [0.3415, 0.3570], [0.0771, 0.0779], [0.138, 0.155], [1451.0, 1660.0]),
    ("break_bolt", 0.69, [0.0800, 0.1999, 0.3998], [0.3991, 0.3998], [0.0946, 0.0948], [0.347, 0.393], [392.0, 455.0]),
    ("break_hinge", 0.62, [0.0834, 0.2085, 0.4170], [0.4170, 0.4180], [0.0987, 0.0989], [0.217, 0.246], [455.0, 515.5]),
    ("break_spring", 0.48, [0.0681, 0.1701, 0.3403], [0.3392, 0.3405], [0.0797, 0.0798], [0.423, 0.497], [677.0, 768.0]),
    ("bend", 0.3, [0.0322, 0.0804, 0.1609], [0.1328, 0.1609], [0.0237, 0.0247], [0.040, 0.046], [680.2, 778.3]),
    ("bend_weld", 0.3, [0.0322, 0.0804, 0.1609], [0.1352, 0.1609], [0.0316, 0.0326], [0.050, 0.058], [378.4, 449.5]),
    ("break_dock", 0.4, [0.040, 0.099, 0.199], [0.179, 0.205], [0.0377, 0.0390], [0.058, 0.064], [1095.0, 1232.0]),
    ("dock", 0.32, [0.033, 0.081, 0.163], [0.140, 0.163], [0.0221, 0.0226], [0.062, 0.080], [2888.0, 3244.0]),
    ("switch", 0.22, [0.0335, 0.0837, 0.1674], [0.1268, 0.1674], [0.0242, 0.0292], [0.022, 0.027], [6334.6, 7369.6]),
    ("power_spark", 0.36, [0.0542, 0.1355, 0.2709], [0.2207, 0.2709], [0.0341, 0.0375], [0.046, 0.052], [4337.6, 4584.0]),
];

/// Every effect of the shipped table, every variant, at strengths 0.05, 0.2, 0.5 and 1 and at
/// pitch 0.5, 1 and 2, through emit, a frame and the offline mixer:
/// - louder with strength (the rms rises, and is linear in the strength), never clipping;
/// - the numbers of effect.md's "Levels" table are the numbers measured.
#[test]
fn every_effect_is_louder_with_strength_never_clips_and_matches_the_doc() {
    let mut e = workshop();
    let list = call(&mut e.app, "effect.list", json!({}));
    let rows = list["effects"].as_array().unwrap().clone();
    // The effects with a sound of their own; the three that run (a loop, no sound: the arc,
    // the hum and the screwdriver's ratchet) are measured in tests/effect_loops.rs, and
    // `lamp_glow` (stage 6 C) is silent: a held glow.
    let sounding = rows.iter().filter(|r| u(&r["variants"]) > 0).count();
    assert_eq!((sounding, rows.len()), (DOC_LEVELS.len(), DOC_LEVELS.len() + 4), "the table has other effects than the doc: {rows:?}");
    let mut wrong: Vec<String> = Vec::new();
    for (name, volume, doc_peaks, doc_peak, doc_rms, doc_len, doc_cent) in DOC_LEVELS {
        let row = rows.iter().find(|r| r["name"] == name).unwrap_or_else(|| panic!("no effect {name}"));
        let info = call(&mut e.app, "effect.info", json!({"name": name}));
        assert_eq!(f(&info["sound"]["volume"]), volume, "{name}: volume");
        let variants = u(&row["variants"]) as usize;
        // over the variants at strength 1, pitch 1: (peak, rms, length, centroid) min and max
        let mut span = [[f64::MAX, f64::MIN]; 4];
        for v in 0..variants {
            let one = single(&mut e.app, name, v);
            for pitch in PITCHES {
                let mut before = 0.0f64;
                let mut per_strength = Vec::new();
                for strength in STRENGTHS {
                    let (h, peak, rms, clipped, _) = hear(&mut e, &one, strength, pitch, [0.0, 0.12]);
                    if clipped != 0 || peak >= 0.75 {
                        wrong.push(format!("{name} variant {v} pitch {pitch} strength {strength}: peak {peak}, {clipped} clipped"));
                    }
                    if rms <= before * 1.5 {
                        wrong
                            .push(format!("{name} variant {v} pitch {pitch}: rms {rms} at strength {strength} after {before}: not louder"));
                    }
                    before = rms;
                    per_strength.push((strength, peak, rms));
                    if pitch == 1.0 && strength == 1.0 {
                        for (i, x) in [peak as f64, h.rms, h.seconds, h.centroid].into_iter().enumerate() {
                            span[i] = [span[i][0].min(x), span[i][1].max(x)];
                        }
                    }
                    if pitch == 1.0
                        && v == 0
                        && let Some(i) = [0.2f32, 0.5, 1.0].iter().position(|x| *x == strength)
                        && (peak - doc_peaks[i]).abs() > 0.0007
                    {
                        wrong.push(format!("{name}: peak {peak:.4} at strength {strength}, effect.md says {}", doc_peaks[i]));
                    }
                }
                // linear in the strength: the level at 0.05 is a twentieth of the level at 1
                let full = per_strength[3];
                for (strength, peak, rms) in &per_strength[..3] {
                    if (peak / full.1 - strength).abs() > 0.01 * strength
                        || (rms / full.2 - *strength as f64).abs() > 0.01 * *strength as f64
                    {
                        wrong.push(format!(
                            "{name} variant {v} pitch {pitch}: at strength {strength} peak {peak} rms {rms}, at 1 peak {} rms {}",
                            full.1, full.2
                        ));
                    }
                }
            }
        }
        println!(
            "{name}: over the variants peak {:.3}..{:.3}, rms {:.4}..{:.4}, length {:.3}..{:.3} s, centroid {:.0}..{:.0} Hz",
            span[0][0], span[0][1], span[1][0], span[1][1], span[2][0], span[2][1], span[3][0], span[3][1]
        );
        let near = |got: [f64; 2], doc: [f32; 2], tol: f64| (got[0] - doc[0] as f64).abs() <= tol && (got[1] - doc[1] as f64).abs() <= tol;
        if !near(span[0], doc_peak, 0.0007) {
            wrong.push(format!("{name}: peak over the variants {:.4}..{:.4}, effect.md says {doc_peak:?}", span[0][0], span[0][1]));
        }
        if !near(span[1], doc_rms, 0.0007) {
            wrong.push(format!("{name}: rms over the variants {:.4}..{:.4}, effect.md says {doc_rms:?}", span[1][0], span[1][1]));
        }
        if !near(span[2], doc_len, 0.007) {
            wrong.push(format!("{name}: length over the variants {:.3}..{:.3} s, effect.md says {doc_len:?}", span[2][0], span[2][1]));
        }
        if !near(span[3], doc_cent, 0.7) {
            wrong.push(format!("{name}: centroid over the variants {:.1}..{:.1} Hz, effect.md says {doc_cent:?}", span[3][0], span[3][1]));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ (2) materials

/// Two sounds are told apart when their centroids or their lengths, each taken as the band
/// over the variants, lie this factor apart. Measured: the variants of one impact effect span
/// up to 1.20 in centroid and 1.27 in length, so 1.3 is "more than two takes of one sound".
const APART: f64 = 1.3;

/// A sound as a band over its variants: centroid Hz and length s, each (lowest, highest).
#[derive(Debug, Clone)]
struct Band {
    name: String,
    material: String,
    centroid: [f64; 2],
    seconds: [f64; 2],
}

/// How far apart two bands are: the factor between the nearer ends (under 1: they overlap).
fn gap(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] / b[1]).max(b[0] / a[1])
}

fn told_apart(a: &Band, b: &Band) -> bool {
    gap(a.centroid, b.centroid) >= APART || gap(a.seconds, b.seconds) >= APART
}

/// The band of `effect` over its variants at full strength and `pitch`, through emit, a frame
/// and the offline mixer.
fn band(e: &mut Engine, name: &str, material: &str, effect: &str, pitch: f32) -> Band {
    let variants = call(&mut e.app, "effect.info", json!({"name": effect}))["sound"]["ref"].as_array().unwrap().len();
    let (mut c, mut l) = ([f64::MAX, f64::MIN], [f64::MAX, f64::MIN]);
    for v in 0..variants {
        let one = single(&mut e.app, effect, v);
        let (h, _, _, _, _) = hear(e, &one, 1.0, pitch, [0.0, 0.12]);
        c = [c[0].min(h.centroid), c[1].max(h.centroid)];
        l = [l[0].min(h.seconds), l[1].max(h.seconds)];
    }
    Band { name: name.to_string(), material: material.to_string(), centroid: c, seconds: l }
}

fn show_band(b: &Band) -> String {
    format!("{} ({}): {:.0}..{:.0} Hz, {:.3}..{:.3} s", b.name, b.material, b.centroid[0], b.centroid[1], b.seconds[0], b.seconds[1])
}

/// The pairs of different materials that are not told apart, as text.
fn confused(bands: &[Band]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, a) in bands.iter().enumerate() {
        for b in &bands[i + 1..] {
            if a.material != b.material && !told_apart(a, b) {
                out.push(format!(
                    "{} | {}: centroids {:.2} apart, lengths {:.2} apart (under 1: the bands overlap)",
                    show_band(a),
                    show_band(b),
                    gap(a.centroid, b.centroid),
                    gap(a.seconds, b.seconds)
                ));
            }
        }
    }
    out
}

const IMPACTS: [&str; 6] = ["impact_rubber", "impact_wood", "impact_plastic", "impact_metal", "impact_metal_bright", "impact_glass"];
const DESTROYS: [&str; 5] = ["destroy_rubber", "destroy_metal", "destroy_wood", "destroy_plastic", "destroy_glass"];

/// At one pitch (parts of the same mass) the six impact effects are six different sounds: by
/// centroid alone every two lie at least 1.3 apart (measured: 1.36 at the nearest, plastic to
/// steel), and the three variants of each differ from each other (by 5 % or more in centroid
/// or length) but by less than any two materials do (1.20 in centroid at most).
#[test]
fn impact_materials_are_told_apart_at_one_pitch_and_their_variants_differ_less() {
    let mut e = workshop();
    let bands: Vec<Band> = IMPACTS.iter().map(|n| band(&mut e, n, n, n, 1.0)).collect();
    let mut wrong = Vec::new();
    for b in &bands {
        println!(
            "{}; variants {:.2} apart in centroid, {:.2} in length",
            show_band(b),
            b.centroid[1] / b.centroid[0],
            b.seconds[1] / b.seconds[0]
        );
        if b.centroid[1] / b.centroid[0] >= APART || b.seconds[1] / b.seconds[0] >= APART {
            wrong.push(format!("the variants of {} differ as much as materials do", show_band(b)));
        }
        if b.centroid[1] / b.centroid[0] < 1.05 && b.seconds[1] / b.seconds[0] < 1.05 {
            wrong.push(format!("the variants of {} are one sound", show_band(b)));
        }
    }
    for w in bands.windows(2) {
        let g = gap(w[0].centroid, w[1].centroid);
        println!("{} to {}: centroids {g:.2} apart", w[0].name, w[1].name);
        if w[1].centroid[0] / w[0].centroid[1] < APART {
            wrong.push(format!("{} and {} are not {APART} apart in centroid", show_band(&w[0]), show_band(&w[1])));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same for the five destroy effects: every two are 1.3 apart in centroid or in length
/// (measured: 1.68 in centroid at the nearest, wood to plastic, which are 2.07 apart in
/// length), and the three takes of each differ by less than any two materials do (1.20 in
/// centroid at most).
#[test]
fn destroy_materials_are_told_apart_and_their_variants_differ_less() {
    let mut e = workshop();
    let bands: Vec<Band> = DESTROYS.iter().map(|n| band(&mut e, n, n, n, 1.0)).collect();
    let mut wrong = confused(&bands);
    for b in &bands {
        println!(
            "{}; variants {:.2} apart in centroid, {:.2} in length",
            show_band(b),
            b.centroid[1] / b.centroid[0],
            b.seconds[1] / b.seconds[0]
        );
        if b.centroid[1] / b.centroid[0] >= APART || b.seconds[1] / b.seconds[0] >= APART {
            wrong.push(format!("the variants of {} differ as much as materials do", show_band(b)));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Whatever two parts of different materials weigh, their hits are told apart: each impact
/// effect at both ends of the band the mass moves the pitch in (0.88 and 1.14;
/// `MASS_PITCH`), every pair of materials at every pair of ends. This is the rule the band
/// was chosen by: the materials are 1.36 apart in centroid at the nearest (plastic to steel,
/// which differ 3.6 times in length), the band is 1.295 from end to end.
#[test]
fn hits_of_different_materials_are_told_apart_whatever_the_parts_weigh() {
    let mut e = workshop();
    let (low, high) = gravivarg::effect::MASS_PITCH;
    assert!((high / low - 1.295).abs() < 0.001, "the band the mass moves the pitch in: {low}..{high}");
    let mut bands = Vec::new();
    for name in IMPACTS {
        for pitch in [low, high] {
            bands.push(band(&mut e, &format!("{name} at pitch {pitch}"), name, name, pitch));
        }
    }
    let wrong = confused(&bands);
    assert!(wrong.is_empty(), "{} pairs of different materials sound alike:\n{}", wrong.len(), wrong.join("\n"));
}

/// A part that breaks is heard at the pitch of its mass too. Every loose kind of the catalog
/// destroyed, each as it is played (its material's destroy effect at its own pitch, all
/// variants), compared pair by pair across materials. (At the two ends of the band this
/// does not hold for every pair: a steel part of 2 g and a wooden part of over 50 g would
/// break alike, 1.12 apart in centroid and 1.06 in length. The catalog has no such pair.)
#[test]
fn destroyed_parts_of_different_materials_are_told_apart_as_they_are_played() {
    let mut e = workshop();
    let mut bands = Vec::new();
    println!("| part | effect | pitch | centroid Hz | length s |");
    for kind in DROP_KINDS {
        reset(&mut e);
        let part = spawn(&mut e.app, kind, [0.0, 0.1], 1);
        let from = last(&mut e.app);
        call(&mut e.app, "body.destroy", json!({"entity": part}));
        step(&mut e.app, 2);
        let b = bursts_after(&mut e.app, from);
        let mine = b.iter().find(|b| b["source"] == "destroyed").unwrap_or_else(|| panic!("{kind} destroyed made no burst: {b:?}"));
        let (effect, pitch) = (s(&mine["effect"]).to_string(), f(&mine["pitch"]));
        let x = band(&mut e, kind, &effect, &effect, pitch);
        println!(
            "| {kind} | {effect} | {pitch:.3} | {:.0}..{:.0} | {:.3}..{:.3} |",
            x.centroid[0], x.centroid[1], x.seconds[0], x.seconds[1]
        );
        bands.push(x);
    }
    let wrong = confused(&bands);
    assert!(wrong.is_empty(), "{} pairs of different materials break alike:\n{}", wrong.len(), wrong.join("\n"));
}

const DROP_KINDS: [&str; 13] =
    ["marble", "weight", "screw", "gear_12", "gear_20", "gear_32", "wheel", "block", "rod_5", "rod_11", "anchor", "drum", "motor"];

/// What a player hears is the effect at the pitch of the part's mass ((10 g / m)^0.08 within
/// 0.88..1.14; the bench, without a mass, at 0.88). The mass moves the pitch by less than the
/// materials are apart: every loose kind of the catalog and the bench, each as it is played
/// when it lands (its material's impact effect at its own pitch, all variants), compared pair
/// by pair across materials.
#[test]
fn parts_of_different_materials_are_told_apart_as_they_are_played() {
    let mut e = workshop();
    let mut bands = Vec::new();
    println!("| part | effect | mass g | pitch | centroid Hz | length s |");
    for kind in DROP_KINDS {
        reset(&mut e);
        let from = last(&mut e.app);
        let part = spawn(&mut e.app, kind, [0.0, 0.1], 1);
        let mass = mass_of(&mut e.app, part);
        step(&mut e.app, 60);
        let b = bursts_after(&mut e.app, from);
        let mine = b.iter().find(|b| b.get("entity").is_some_and(|x| ent(x) == part)).unwrap_or_else(|| panic!("{kind} made no burst"));
        let (effect, pitch) = (s(&mine["effect"]).to_string(), f(&mine["pitch"]));
        let x = band(&mut e, kind, &effect, &effect, pitch);
        println!(
            "| {kind} | {effect} | {:.2} | {pitch:.3} | {:.0}..{:.0} | {:.3}..{:.3} |",
            mass * 1000.0,
            x.centroid[0],
            x.centroid[1],
            x.seconds[0],
            x.seconds[1]
        );
        bands.push(x);
    }
    // the bench answers every hit on it with its own material at the pitch of what has no mass
    reset(&mut e);
    let from = last(&mut e.app);
    spawn(&mut e.app, "marble", [0.0, 0.1], 1);
    step(&mut e.app, 60);
    let bench = e.app.world.find_by_name("bench")[0];
    let b = bursts_after(&mut e.app, from);
    let its = b.iter().find(|b| b.get("entity").is_some_and(|x| ent(x) == bench)).expect("the bench made no burst");
    let (effect, pitch) = (s(&its["effect"]).to_string(), f(&its["pitch"]));
    let x = band(&mut e, "the bench", &effect, &effect, pitch);
    println!(
        "| the bench | {effect} | - | {pitch:.3} | {:.0}..{:.0} | {:.3}..{:.3} |",
        x.centroid[0], x.centroid[1], x.seconds[0], x.seconds[1]
    );
    bands.push(x);
    let wrong = confused(&bands);
    assert!(
        wrong.is_empty(),
        "{} pairs of different materials sound alike (neither centroid nor length {APART} apart):\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

// ------------------------------------------------------------------------------------ (2) breaks

/// The effects a connector plays when it breaks (`joint.Stress`): the common one and the five
/// kinds that have their own.
const BREAKS: [&str; 6] = ["break", "break_weld", "break_screw", "break_bolt", "break_hinge", "break_spring"];

/// The rms of the loudest 20 ms of a sound (windows a quarter of that apart).
fn loudest_20ms(x: &[f32]) -> f64 {
    (0..x.len().saturating_sub(960)).step_by(240).map(|i| rms_of(&x[i..i + 960])).fold(0.0, f64::max)
}

/// How loud the first fifth of a second of a sound is to an ear: its power weighted by the
/// A curve (IEC 61672: the ear hears 150 Hz 16 dB less well than 1 kHz), as a level in dB
/// (relative: only differences mean something).
fn a_weighted_db(x: &[f32]) -> f64 {
    let (p, hz) = power_spectrum(&x[..9600.min(x.len())]);
    let weight = |f: f64| {
        let f2 = f * f;
        let r = 12194.0f64.powi(2) * f2 * f2
            / ((f2 + 20.6f64.powi(2)) * ((f2 + 107.7f64.powi(2)) * (f2 + 737.9f64.powi(2))).sqrt() * (f2 + 12194.0f64.powi(2)));
        (r * 1.2589).powi(2)
    };
    let power: f64 = p.iter().enumerate().skip(1).map(|(k, v)| v * weight(k as f64 * hz)).sum();
    10.0 * power.max(1e-30).log10()
}

/// What the mixer plays when `effects` (name, strength) start in one frame at the listener:
/// (peak, samples over full scale, the samples of the first 2 s).
fn hear_together(e: &mut Engine, effects: &[(&str, f32)]) -> (f32, u64, Vec<f32>) {
    call(&mut e.app, "audio.stop", json!({"all": true}));
    call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
    let from = last(&mut e.app);
    for (effect, strength) in effects {
        call(&mut e.app, "effect.emit", json!({"effect": effect, "pos": [0.0, 0.12], "strength": strength}));
    }
    frame(e);
    let b = bursts_after(&mut e.app, from);
    assert!(b.len() == effects.len() && b.iter().all(|b| b["outcome"] == "played"), "{b:?}");
    let (x, r) = render(&mut e.app, 2.0);
    assert_eq!(r["voices_after"], 0);
    (f(&r["peak"]), u(&r["clipped"]), x)
}

/// A break is heard over a hit. Nobody here can hear, so in numbers: the weakest a break
/// plays (strength 0.7: a load just over the limit) peaks higher than the hardest hit of any
/// material at full strength and is louder to the ear, by 1.5 dB or more of A-weighted level
/// over the hit that is loudest by that measure (a steel one; the measure that says a thud
/// at 150 Hz is heard 16 dB less well than a click at 1 kHz). A break that a blow caused
/// plays at full strength (a blow breaks from twice the limit): 3 dB more. A frame starts
/// all its sounds quieter by one factor when they add up to too much, so what is louder
/// alone is louder together; and all six break effects at full strength with the hardest
/// hit in one frame stay under the knee of the limiter (0.75), no sample over full scale.
#[test]
fn a_break_is_heard_over_the_hardest_hit_and_never_clips() {
    let weakest = gravivarg::joint::stress::BREAK_STRENGTH;
    assert_eq!(weakest, 0.7);
    let mut e = workshop();
    let at = [0.0, 0.12];
    // The hardest hit: every impact effect, every variant, at full strength.
    let (mut hit_peak, mut hit_db, mut hit_loud) = (0.0f32, f64::MIN, 0.0f64);
    let (mut hardest, mut loudest) = (String::new(), String::new());
    for name in IMPACTS {
        for v in 0..3 {
            let one = single(&mut e.app, name, v);
            let (_, peak, _, clipped, x) = hear(&mut e, &one, 1.0, 1.0, at);
            assert_eq!(clipped, 0);
            hit_loud = hit_loud.max(loudest_20ms(&x));
            if peak > hit_peak {
                (hit_peak, hardest) = (peak, one.clone());
            }
            let db = a_weighted_db(&x);
            if db > hit_db {
                (hit_db, loudest) = (db, one);
            }
        }
    }
    println!(
        "the hardest hits at full strength: {hardest} peaks at {hit_peak:.3}; {loudest} is the loudest to the ear; the loudest 20 ms of any have an rms of {hit_loud:.4}"
    );
    let mut wrong = Vec::new();
    let mut singles = Vec::new();
    for name in BREAKS {
        let (mut peaks, mut over, mut louds) = ([f32::MAX, 0.0f32], [f64::MAX, f64::MIN], [f64::MAX, 0.0f64]);
        for v in 0..3 {
            let one = single(&mut e.app, name, v);
            let (_, peak, _, clipped, x) = hear(&mut e, &one, weakest, 1.0, at);
            let (db, loud) = (a_weighted_db(&x) - hit_db, loudest_20ms(&x));
            peaks = [peaks[0].min(peak), peaks[1].max(peak)];
            over = [over[0].min(db), over[1].max(db)];
            louds = [louds[0].min(loud), louds[1].max(loud)];
            if clipped != 0 || peak <= hit_peak * 1.1 || db < 1.5 {
                wrong.push(format!(
                    "{name} variant {v} at strength {weakest}: peak {peak:.3} (the hardest hit {hit_peak:.3}), {db:.1} dB over the loudest hit, {clipped} clipped"
                ));
            }
            // With both of those hits in the same frame: nothing clips.
            let (mix_peak, mix_clipped, _) = hear_together(&mut e, &[(&one, weakest), (&hardest, 1.0), (&loudest, 1.0)]);
            if mix_clipped != 0 || mix_peak >= 0.75 {
                wrong.push(format!("{name} variant {v} with the hardest hits: peak {mix_peak:.3}, {mix_clipped} clipped"));
            }
            if v == 0 {
                singles.push(one);
            }
        }
        println!(
            "{name} at strength {weakest}: peak {:.3}..{:.3}, {:.1}..{:.1} dB(A) over the loudest hit, loudest 20 ms rms {:.4}..{:.4}",
            peaks[0], peaks[1], over[0], over[1], louds[0], louds[1]
        );
    }
    // Everything that can break in one frame, at full strength, and the hits.
    let mut all: Vec<(&str, f32)> = singles.iter().map(|n| (n.as_str(), 1.0)).collect();
    all.push((&hardest, 1.0));
    all.push((&loudest, 1.0));
    let (peak, clipped, _) = hear_together(&mut e, &all);
    println!("six breaks at full strength and the two hardest hits in one frame: peak {peak:.3}, {clipped} clipped");
    if clipped != 0 || peak >= 0.75 {
        wrong.push(format!("six breaks and two hits in one frame: peak {peak:.3}, {clipped} clipped"));
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The six break effects are six different sounds: every two lie 1.3 apart in centroid or
/// in length, as the materials of the hits do, and the three variants of each differ by less.
#[test]
fn the_breaks_of_different_kinds_are_told_apart() {
    let mut e = workshop();
    let bands: Vec<Band> = BREAKS.iter().map(|n| band(&mut e, n, n, n, 1.0)).collect();
    let mut wrong = confused(&bands);
    for b in &bands {
        println!(
            "{}; variants {:.2} apart in centroid, {:.2} in length",
            show_band(b),
            b.centroid[1] / b.centroid[0],
            b.seconds[1] / b.seconds[0]
        );
        if b.centroid[1] / b.centroid[0] >= APART || b.seconds[1] / b.seconds[0] >= APART {
            wrong.push(format!("the variants of {} differ as much as kinds do", show_band(b)));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The effects a fixed connector plays as it bends (`joint.Stress`, a `yield_torque`): the
/// common one and the weld's own.
const BENDS: [&str; 2] = ["bend", "bend_weld"];

/// A weld that sags creaks: a tick when the bend starts and one for every 0.05 rad it bends
/// on, twenty a second at 1 rad/s. Nobody here can hear, so in numbers:
/// - a tick is heard for under 0.06 s (to 1 % of its peak), so a creak is ticks and no tone;
///   the mixer holds two voices of it at most (its tail under that 1 % included);
/// - the loudest a creak plays (full strength: bending at its full rate) peaks at 0.8 of the
///   weakest break (strength 0.7) of any kind or lower and is 10 dB(A) or more quieter to
///   the ear (measured: 14.0 to 14.9): the snap that ends a sag is heard over it;
/// - a tick is told apart from every break and from every hit (1.3 apart in centroid or in
///   length), the weld's from the common one, and the three takes of each differ by less;
/// - a second of it at its fastest, a tick every three ticks at full strength, with the
///   break of the weld at full strength in the frame of the last tick: no sample over full
///   scale, and the peak under the knee of the limiter (0.75).
#[test]
fn a_creak_is_quieter_than_the_break_that_ends_it_told_apart_and_never_clips() {
    assert_eq!(gravivarg::joint::stress::CREAK_EVERY, 0.05);
    let mut e = workshop();
    let at = [0.0, 0.12];
    let mut wrong = Vec::new();
    // The weakest break: every break effect, every variant, at the strength of a load at
    // its limit.
    let weakest = gravivarg::joint::stress::BREAK_STRENGTH;
    let (mut break_peak, mut break_db) = (f32::MAX, f64::MAX);
    for name in BREAKS {
        for v in 0..3 {
            let one = single(&mut e.app, name, v);
            let (_, peak, _, _, x) = hear(&mut e, &one, weakest, 1.0, at);
            break_peak = break_peak.min(peak);
            break_db = break_db.min(a_weighted_db(&x));
        }
    }
    for name in BENDS {
        let (mut peaks, mut under, mut len) = ([f32::MAX, 0.0f32], [f64::MAX, f64::MIN], 0.0f64);
        for v in 0..3 {
            let one = single(&mut e.app, name, v);
            let (h, peak, _, clipped, x) = hear(&mut e, &one, 1.0, 1.0, at);
            let db = break_db - a_weighted_db(&x);
            peaks = [peaks[0].min(peak), peaks[1].max(peak)];
            under = [under[0].min(db), under[1].max(db)];
            len = len.max(h.seconds);
            if clipped != 0 || peak >= break_peak * 0.8 || db < 10.0 || h.seconds >= 0.06 {
                wrong.push(format!(
                    "{name} variant {v} at full strength: peak {peak:.3} (the weakest break {break_peak:.3}), {db:.1} dB(A) under it, {:.3} s long, {clipped} clipped",
                    h.seconds
                ));
            }
        }
        println!(
            "{name} at full strength: peak {:.3}..{:.3} (the weakest break {break_peak:.3}), {:.1}..{:.1} dB(A) under the weakest break, {len:.3} s at the longest",
            peaks[0], peaks[1], under[0], under[1]
        );
    }
    // Told apart: from each other, from every break, from every hit.
    let bends: Vec<Band> = BENDS.iter().map(|n| band(&mut e, n, n, n, 1.0)).collect();
    let others: Vec<Band> = BREAKS.iter().chain(IMPACTS.iter()).map(|n| band(&mut e, n, n, n, 1.0)).collect();
    for (i, b) in bends.iter().enumerate() {
        println!("{}", show_band(b));
        if b.centroid[1] / b.centroid[0] >= APART || b.seconds[1] / b.seconds[0] >= APART {
            wrong.push(format!("the variants of {} differ as much as kinds do", show_band(b)));
        }
        for o in bends[i + 1..].iter().chain(others.iter()) {
            if !told_apart(b, o) {
                wrong.push(format!(
                    "{} | {}: centroids {:.2} apart, lengths {:.2} apart",
                    show_band(b),
                    show_band(o),
                    gap(b.centroid, o.centroid),
                    gap(b.seconds, o.seconds)
                ));
            }
        }
    }
    println!(
        "bend | bend_weld: centroids {:.2} apart, lengths {:.2} apart",
        gap(bends[0].centroid, bends[1].centroid),
        gap(bends[0].seconds, bends[1].seconds)
    );
    // A second of the fastest creak, then the snap.
    for name in BENDS {
        let takes: Vec<String> = (0..3).map(|v| single(&mut e.app, name, v)).collect();
        let snap = single(&mut e.app, "break_weld", 0);
        call(&mut e.app, "audio.stop", json!({"all": true}));
        call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
        let (mut peak, mut clipped, mut loudest_voices) = (0.0f32, 0u64, 0u64);
        for i in 0..20usize {
            let from = last(&mut e.app);
            call(&mut e.app, "effect.emit", json!({"effect": takes[i % 3], "pos": at, "strength": 1.0}));
            if i == 19 {
                call(&mut e.app, "effect.emit", json!({"effect": snap, "pos": at, "strength": 1.0}));
            }
            frame(&mut e);
            let b = bursts_after(&mut e.app, from);
            assert!(b.iter().all(|b| b["outcome"] == "played"), "{b:?}");
            // Three ticks: a twentieth of a second.
            let (_, r) = render(&mut e.app, 0.05);
            peak = peak.max(f(&r["peak"]));
            clipped += u(&r["clipped"]);
            if i < 19 {
                loudest_voices = loudest_voices.max(u(&r["voices_after"]));
            }
        }
        let (_, r) = render(&mut e.app, 2.0);
        peak = peak.max(f(&r["peak"]));
        clipped += u(&r["clipped"]);
        assert_eq!(r["voices_after"], 0);
        println!(
            "a second of {name} at twenty a second, then break_weld at full strength: peak {peak:.3}, {clipped} clipped, {loudest_voices} voices left after a twentieth of a second at most"
        );
        if clipped != 0 || peak >= 0.75 || loudest_voices > 2 {
            wrong.push(format!("a second of {name} and the snap: peak {peak:.3}, {clipped} clipped, {loudest_voices} voices over"));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// A tool for tuning a sound nobody can hear: `GV_CANDIDATES=<file>` names a JSON file
/// `{"<name>": {"ref": ["synth:..", ..], "volume": 0.5}, ..}`; every variant is measured as
/// the tests here measure the shipped ones (docs/systems/effect.md, "Levels").
///
/// ```text
/// GV_CANDIDATES=/tmp/c.json cargo test -p gravivarg --test effect_sound measure_candidates -- --ignored --nocapture
/// ```
#[test]
#[ignore]
fn measure_candidates() {
    let Ok(path) = std::env::var("GV_CANDIDATES") else {
        println!("GV_CANDIDATES is not set: nothing to measure");
        return;
    };
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut e = workshop();
    for (name, sound) in file.as_object().unwrap() {
        for (v, r) in sound["ref"].as_array().unwrap().iter().enumerate() {
            let one = format!("cand_{name}_{v}");
            call(&mut e.app, "effect.define", json!({"name": one, "sound": {"ref": r, "volume": sound["volume"]}}));
            let (h, peak, _, clipped, x) = hear(&mut e, &one, 1.0, 1.0, [0.0, 0.12]);
            let (_, weak, _, _, y) = hear(&mut e, &one, 0.7, 1.0, [0.0, 0.12]);
            println!(
                "{name} {v}: peak {peak:.3} ({:.2} of its volume, {clipped} clipped), at 0.7: peak {weak:.3}, A {:.1} dB, loudest 20 ms {:.4}; rms {:.4}, {:.3} s, centroid {:.0} Hz",
                peak / f(&sound["volume"]),
                a_weighted_db(&y),
                loudest_20ms(&y),
                h.rms,
                h.seconds,
                h.centroid
            );
            let _ = x;
        }
    }
}

// ------------------------------------------------------------------------------------ (3) drops

/// One part let go above the bench of the settled workshop.
#[derive(Debug, Clone)]
struct Drop {
    kind: String,
    h: f32,
    mass: f32,
    /// Its downward speed at the start of the tick of its first burst, m/s.
    v_before: f32,
    /// The first burst of the part: (tick after the drop, strength, pitch).
    first: Option<(u64, f32, f32)>,
    /// Every burst of the part: (ticks after the drop, strength).
    mine: Vec<(u64, f32)>,
    /// Bursts in the 600 ticks after the 300 of the drop.
    at_rest: usize,
    asleep_after: u64,
}

fn drop_part(e: &mut Engine, kind: &str, h: f32) -> Drop {
    reset(e);
    let app = &mut e.app;
    let from = last(app);
    let t0 = app.world.tick;
    let part = spawn(app, kind, [0.0, 0.04 + h], 1);
    let mass = mass_of(app, part);
    let (mut v_before, mut seen, mut asleep_after) = (0.0f32, false, 0);
    // The speed a tick ended with is the way it went in that tick (semi-implicit Euler).
    let (mut y, mut v) = (pos_of(app, part)[1], 0.0f32);
    for t in 0..300u64 {
        step(app, 1);
        let now = pos_of(app, part)[1];
        if !seen && bursts_after(app, from).iter().any(|b| b.get("entity").is_some_and(|x| ent(x) == part)) {
            (v_before, seen) = (v, true);
        }
        (v, y) = ((y - now) * 60.0, now);
        if asleep_after == 0 && awake(app) == 0 {
            asleep_after = t + 1;
        }
    }
    let bursts = bursts_after(app, from);
    let mine: Vec<(u64, f32)> = bursts
        .iter()
        .filter(|b| b.get("entity").is_some_and(|x| ent(x) == part))
        .map(|b| (u(&b["tick"]) - t0, f(&b["strength"])))
        .collect();
    let first = bursts
        .iter()
        .find(|b| b.get("entity").is_some_and(|x| ent(x) == part))
        .map(|b| (u(&b["tick"]) - t0, f(&b["strength"]), f(&b["pitch"])));
    let after = last(app);
    step(app, 600);
    let at_rest = bursts_after(app, after).len();
    Drop { kind: kind.to_string(), h, mass, v_before, first, mine, at_rest, asleep_after }
}

/// Every loose kind dropped on the bench from four heights. The speed it arrives at is its
/// own (the way it went in the tick before the hit), its mass is `body.info`'s, and the energy
/// rule of effect.md is worked out here: strength = sqrt(m v² / 2 / full_energy), at most 1,
/// with v between the speed it arrived at and that speed plus one tick of gravity (the tick's
/// gravity is in the impulse). Asserted at every height, the slow hits from 0.02 m (0.2 to
/// 0.32 m/s, which two ticks can share) included:
/// - one burst of the part, at its first hit, and none in the 600 ticks after it has come to rest;
/// - the strength is the rule's, within 5 % (measured: 1.00 to 1.03 of it);
/// - the pitch is (10 g / m)^0.08, within 0.88..1.14.
#[test]
fn a_drop_is_one_burst_per_body_as_strong_as_its_energy_and_rest_is_silent() {
    let mut e = workshop();
    let mut wrong = Vec::new();
    println!(
        "| kind | h m | mass g | arrives m/s | rule strength (v .. v + g dt) | heard | heard / rule | pitch | rule pitch | bursts of the part (tick: strength) | asleep after | at rest |"
    );
    for kind in DROP_KINDS {
        for h in [0.02f32, 0.05, 0.1, 0.2] {
            let d = drop_part(&mut e, kind, h);
            let k = (d.mass / (2.0 * FULL_ENERGY)).sqrt();
            let (lo, hi) = ((d.v_before * k).min(1.0), ((d.v_before + G / 60.0) * k).min(1.0));
            let rule_pitch = (0.01 / d.mass).powf(0.08).clamp(0.88, 1.14);
            let (heard, pitch) = d.first.map_or((f32::NAN, f32::NAN), |x| (x.1, x.2));
            let list: Vec<String> = d.mine.iter().map(|(t, s)| format!("{t}: {s:.3}")).collect();
            println!(
                "| {} | {} | {:.2} | {:.3} | {lo:.3} .. {hi:.3} | {heard:.3} | {:.2} | {pitch:.3} | {rule_pitch:.3} | {} | {} | {} |",
                d.kind,
                d.h,
                d.mass * 1000.0,
                d.v_before,
                heard / hi,
                list.join(", "),
                d.asleep_after,
                d.at_rest
            );
            if d.at_rest != 0 {
                wrong.push(format!("{kind} from {h} m: {} bursts while it rests", d.at_rest));
            }
            if (pitch - rule_pitch).abs() > 0.002 {
                wrong.push(format!("{kind}: pitch {pitch}, the rule gives {rule_pitch}"));
            }
            if d.mine.len() != 1 {
                wrong.push(format!("{kind} from {h} m: {} bursts of the part: {list:?}", d.mine.len()));
            }
            if !(heard >= lo * 0.95 && heard <= hi * 1.05) {
                wrong.push(format!("{kind} from {h} m: heard at {heard}, the energy rule gives {lo} .. {hi}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ (3) slow hits

/// Where a part of `kind` rests on the bench (the height of its origin), layer 1.
fn rest_height(e: &mut Engine, kind: &str) -> f32 {
    reset(e);
    let part = spawn(&mut e.app, kind, [0.0, 0.04], 1);
    step(&mut e.app, 300);
    pos_of(&e.app, part)[1]
}

/// A part put `gap` above where it rests, moving down at `v`: the speed it closes at
/// (sqrt(v² + 2 g gap)), the strength of its burst (None: nothing was heard), its bursts.
fn set_down(e: &mut Engine, kind: &str, rest: f32, gap: f32, v: f32) -> (f32, Option<f32>, usize, f32) {
    reset(e);
    let app = &mut e.app;
    let from = last(app);
    let part = spawn_forced(app, kind, [0.0, rest + gap], 1);
    let mass = mass_of(app, part);
    call(app, "physics.set_velocity", json!({"entity": part, "linvel": [0.0, -v]}));
    step(app, 45);
    let mine: Vec<f32> =
        bursts_after(app, from).iter().filter(|b| b.get("entity").is_some_and(|x| ent(x) == part)).map(|b| f(&b["strength"])).collect();
    ((v * v + 2.0 * G * gap).sqrt(), mine.first().copied(), mine.len(), mass)
}

/// A part set down at ONE speed, 100 times, each time a little further from the bench (the
/// gap spread over the way it goes in two ticks, so the contact starts at every phase of a
/// tick). The closing speeds of one row differ by at most 1.2 (1.6 dB at 0.13 m/s). Whatever
/// the phase: no hit physics reports is judged too slow, none is heard twice, and the
/// strengths of a row lie within 3 dB (measured 0.4 to 1.9 dB; before the whole-hit rule 4 to
/// 9 dB, with 17 of the 600 lost).
///
/// The limit that is left is physics' own (physics.md, "Impacts"): a hit whose two physics
/// steps each stay under the threshold is never reported, so one that closes at under twice
/// the threshold's speed (2 x 3.5 x 9.81 / 480 = 0.143 m/s) can go unheard. Measured: 1 of the
/// 100 at 0.13 m/s (closing at 0.135 m/s), none from 0.16 m/s on.
#[test]
fn a_part_set_down_at_one_speed_sounds_the_same_whatever_the_phase() {
    let mut e = workshop();
    let mut wrong = Vec::new();
    println!(
        "| kind | set down at m/s | closes at m/s | heard | lost (reported and too slow / never reported) | twice | weighed / closing: min, 10th, median, max | under 0.9 | under 0.75 | strength min..max | spread dB |"
    );
    let (mut all, mut all_lost, mut all_short) = (0, 0, 0);
    for (kind, v) in [("marble", 0.13f32), ("marble", 0.16), ("marble", 0.2), ("marble", 0.25), ("marble", 0.3), ("weight", 0.2)] {
        let rest = rest_height(&mut e, kind);
        let (mut ratios, mut strengths) = (Vec::new(), Vec::new());
        let (mut soft, mut unseen, mut twice) = (0, 0, 0);
        let (mut lo_c, mut hi_c, mut fastest_lost) = (f32::MAX, f32::MIN, 0.0f32);
        for k in 0..100 {
            let gap = 0.0002 + (k as f32 + 0.5) / 100.0 * 2.0 * v / 60.0;
            let before = stats(&mut e.app)["impacts"].clone();
            let (closing, strength, n, mass) = set_down(&mut e, kind, rest, gap, v);
            let after = stats(&mut e.app)["impacts"].clone();
            (lo_c, hi_c) = (lo_c.min(closing), hi_c.max(closing));
            twice += usize::from(n > 1);
            match strength {
                Some(st) => {
                    strengths.push(st);
                    ratios.push(st * (2.0 * FULL_ENERGY / mass).sqrt() / closing);
                }
                None => {
                    fastest_lost = fastest_lost.max(closing);
                    if u(&after["seen"]) > u(&before["seen"]) {
                        soft += 1;
                    } else {
                        unseen += 1;
                    }
                }
            }
        }
        ratios.sort_by(f32::total_cmp);
        strengths.sort_by(f32::total_cmp);
        let (smin, smax) = (strengths[0], strengths[strengths.len() - 1]);
        let spread = 20.0 * (smax / smin).log10();
        let short = ratios.iter().filter(|r| **r < 0.9).count();
        println!(
            "| {kind} | {v} | {lo_c:.3}..{hi_c:.3} | {} | {} ({soft} / {unseen}) | {twice} | {:.2}, {:.2}, {:.2}, {:.2} | {short} | {} | {smin:.3}..{smax:.3} | {spread:.1} |",
            strengths.len(),
            soft + unseen,
            ratios[0],
            ratios[ratios.len() / 10],
            ratios[ratios.len() / 2],
            ratios[ratios.len() - 1],
            ratios.iter().filter(|r| **r < 0.75).count(),
        );
        all += 100;
        all_lost += soft + unseen;
        all_short += short;
        // A hit physics reported is heard. One it never reported closes under twice the
        // threshold's speed, and a row has one of them at most.
        if soft > 0 || unseen > 1 || (unseen > 0 && fastest_lost >= 2.0 * THRESHOLD_SPEED) {
            wrong.push(format!(
                "{kind} set down at {v} m/s: {} of 100 hits are not heard ({soft} reported and judged too slow, {unseen} never reported), the fastest closing at {fastest_lost:.3} m/s (min_speed is 0.1; under {:.3} m/s a hit may go unreported)",
                soft + unseen,
                2.0 * THRESHOLD_SPEED
            ));
        }
        if twice > 0 {
            wrong.push(format!("{kind} set down at {v} m/s: {twice} hits are heard twice"));
        }
        if spread > 3.0 {
            wrong.push(format!(
                "{kind} set down at {v} m/s (closing at {lo_c:.3}..{hi_c:.3} m/s, {:.1} dB apart): heard at strengths {smin:.3}..{smax:.3}, {spread:.1} dB apart; {short} of {} weighed under 0.9 of the closing speed, the least at {:.2}",
                20.0 * (hi_c / lo_c).log10(),
                strengths.len(),
                ratios[0]
            ));
        }
    }
    println!("of {all} hits {all_lost} are lost and {all_short} are weighed under 0.9 of their closing speed");
    assert!(all_lost <= 1 && all_short <= 6, "of {all} hits {all_lost} are lost and {all_short} weighed under 0.9 of their closing speed");
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ (3) rolling and sliding

/// Bursts that name `part` as the one that sounds, since `from`:
/// (ticks since `t0`, effect, strength, what it hit: the bench, the slope or another entity).
fn bursts_of(app: &mut App, from: u64, t0: u64, part: Entity) -> Vec<(u64, String, f32, String)> {
    let named = |app: &App, name: &str| app.world.find_by_name(name).first().copied();
    let (bench, slope) = (named(app, "bench"), named(app, "slope"));
    bursts_after(app, from)
        .iter()
        .filter(|b| b.get("entity").is_some_and(|x| ent(x) == part))
        .map(|b| {
            let other = b.get("other").map(ent);
            let what = if other.is_some() && other == bench {
                "the bench".to_string()
            } else if other.is_some() && other == slope {
                "the slope".to_string()
            } else {
                other.map_or(String::new(), |o| format!("{o}"))
            };
            (u(&b["tick"]) - t0, s(&b["effect"]).to_string(), f(&b["strength"]), what)
        })
        .collect()
}

/// Rolling and sliding are no stream of hits: a marble down a wooden slope at two angles, a
/// marble, a wheel and a gear rolling along the bench, a block, a rod and a weight sliding on
/// it. No burst of the part while it rolls or slides; what is heard is where it lands at the
/// foot of the slope and where it runs into the wall at the end of the bench, each once, at
/// the strength of the speed it has there.
#[test]
fn rolling_and_sliding_are_no_stream_of_hits() {
    let mut e = workshop();
    let mut wrong = Vec::new();
    // A marble down a wooden slope (a fixed board on layer 1), at two angles.
    for angle in [0.26f32, 0.6] {
        reset(&mut e);
        let app = &mut e.app;
        let (c, half) = ([-0.12f32, 0.09], 0.12f32);
        let comps = json!({
            "core.Transform2D": {"pos": c, "rot": -angle},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [half, 0.004]}}, "friction": 0.8},
            "physics.DepthLayer": {"index": 1},
            "body.Body": {"material": "wood", "friction": 0.8}
        });
        call(app, "entity.spawn", json!({"name": "slope", "components": comps}));
        // 2 mm above the board, 0.09 m up the slope from its middle
        let (sin, cos) = (angle.sin(), angle.cos());
        let up = 0.09f32;
        let on = [c[0] - up * cos, c[1] + up * sin];
        let at = [on[0] + (0.004 + 0.0083 + 0.002) * sin, on[1] + (0.004 + 0.0083 + 0.002) * cos];
        let from = last(app);
        let t0 = app.world.tick;
        let marble = spawn_forced(app, "marble", at, 1);
        let (mut on_slope, mut top_speed) = (0u64, 0.0f32);
        let mut p = pos_of(app, marble);
        for t in 0..400u64 {
            step(app, 1);
            let q = pos_of(app, marble);
            let speed = ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2)).sqrt() * 60.0;
            p = q;
            // still over the board (its lower end is at c + half (cos, -sin))
            if q[0] < c[0] + half * cos - 0.01 {
                on_slope = t + 1;
                top_speed = top_speed.max(speed);
            }
        }
        let all = bursts_of(app, from, t0, marble);
        let rolling: Vec<_> = all.iter().filter(|b| b.0 > 12 && b.0 <= on_slope).collect();
        println!(
            "marble down a slope of {angle} rad: on it for {on_slope} ticks, up to {top_speed:.3} m/s; bursts of the marble while it rolled (after tick 12) {rolling:?}; all {all:?}"
        );
        if !(on_slope >= 50 && top_speed > 0.2) {
            wrong.push(format!("slope of {angle}: the marble did not roll down it ({on_slope} ticks, {top_speed} m/s)"));
        }
        if !rolling.is_empty() || all.iter().filter(|b| b.3 == "the slope").count() > 1 {
            wrong.push(format!("slope of {angle}: the rolling marble made {rolling:?} (all: {all:?})"));
        }
        if all.len() > 3 {
            wrong.push(format!("slope of {angle}: {} bursts of the marble in 400 ticks: {all:?}", all.len()));
        }
    }
    // Along the bench: a marble, a wheel and a gear rolling, a block, a rod and a weight sliding.
    for (kind, v, roll) in [
        ("marble", 0.3f32, true),
        ("wheel", 0.2, true),
        ("wheel", 0.4, true),
        ("gear_32", 0.2, true),
        ("block", 0.5, false),
        ("rod_11", 0.5, false),
        ("weight", 0.5, false),
    ] {
        let rest = rest_height(&mut e, kind);
        reset(&mut e);
        let app = &mut e.app;
        let part = spawn_forced(app, kind, [-0.17, rest + 0.0002], 1);
        step(app, 90);
        let from = last(app);
        let t0 = app.world.tick;
        let start = pos_of(app, part);
        let spin = if roll { -v / rest } else { 0.0 };
        call(app, "physics.set_velocity", json!({"entity": part, "linvel": [v, 0.0], "angvel": spin}));
        let mut moving = 0;
        let mut p = start;
        for t in 0..180u64 {
            step(app, 1);
            let q = pos_of(app, part);
            if (q[0] - p[0]).abs() * 60.0 > 0.01 {
                moving = t + 1;
            }
            p = q;
        }
        let went = p[0] - start[0];
        let all = bursts_of(app, from, t0, part);
        println!(
            "{kind} {} along the bench at {v} m/s: went {went:.3} m in {moving} ticks (ends at y {:.4}, rest {rest:.4}); {} bursts of the part: {all:?}",
            if roll { "rolling" } else { "sliding" },
            p[1],
            all.len()
        );
        if went < 0.15 {
            wrong.push(format!("{kind}: went only {went} m"));
        }
        // on its way: before the last four ticks of its travel (where it meets the wall)
        let on_the_way: Vec<_> = all.iter().filter(|b| b.0 + 4 < moving).collect();
        if !on_the_way.is_empty() {
            wrong.push(format!("{kind} at {v} m/s made bursts on its way: {on_the_way:?}"));
        }
        if all.len() > 2 {
            wrong.push(format!("{kind} at {v} m/s: {} bursts: {all:?}", all.len()));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ (3) machines

/// A z12 pinion on a motor pin driving a z20 gear on a free pin (tests/effect.rs `gear_train`).
fn gear_train(app: &mut App, speed: f32) {
    let (drive, driven) = ([-0.02, 0.12], [0.012, 0.12]);
    spawn(app, "gear_12", drive, 1);
    call(app, "build.axle", json!({"at": drive, "motor": true, "speed": speed}));
    spawn_forced(app, "gear_20", driven, 1);
    call(app, "build.axle", json!({"at": driven}));
}

/// A rover built with the building tools (tests/effect.rs `build_rover`).
fn build_rover(app: &mut App, at: [f32; 2]) -> [Entity; 2] {
    spawn(app, "rod_11", at, 2);
    let pins: Vec<Entity> = [-0.05, 0.05]
        .iter()
        .map(|dx| {
            let axle = [at[0] + dx, at[1]];
            let item = spawn(app, "motor", axle, 3);
            let wheel = spawn(app, "wheel", axle, 4);
            let pin = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
            assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
            pin
        })
        .collect();
    [pins[0], pins[1]]
}

fn drive(app: &mut App, pins: [Entity; 2], speed: f32) {
    for pin in pins {
        call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": speed, "max_torque": 0.02}));
    }
}

fn pour_marbles(app: &mut App) {
    for row in 0..3 {
        for i in 0..29 - (row % 2) {
            let at = [-0.238 + 0.0165 * i as f32 + (row % 2) as f32 * 0.00825, 0.012 + 0.02 * row as f32];
            spawn(app, "marble", at, 3);
        }
    }
}

/// One second of a running scene (60 ticks, a frame and 1/60 s of the mixer after each).
#[derive(Debug, Clone, Default)]
struct Second {
    bursts: u64,
    started: u64,
    /// the strengths of the second's bursts (as many as effect.recent held)
    strengths: Vec<f32>,
    /// of the stereo output
    peak: f32,
    rms: f64,
    clipped: u64,
    voices: u64,
    most_in_a_tick: u64,
    most_in_a_frame: u64,
}

impl Second {
    fn mean(&self) -> f32 {
        self.strengths.iter().sum::<f32>() / self.strengths.len().max(1) as f32
    }
    fn loudest(&self) -> f32 {
        self.strengths.iter().fold(0.0, |m, x| m.max(*x))
    }
}

fn second(e: &mut Engine) -> Second {
    let before = stats(&mut e.app);
    let from = last(&mut e.app);
    let mut sec = Second::default();
    let mut energy = 0.0f64;
    for _ in 0..60 {
        let a = stats(&mut e.app);
        step(&mut e.app, 1);
        let b = stats(&mut e.app);
        frame(e);
        let c = stats(&mut e.app);
        sec.most_in_a_tick = sec.most_in_a_tick.max(u(&b["total"]["emitted"]) - u(&a["total"]["emitted"]));
        sec.most_in_a_frame = sec.most_in_a_frame.max(u(&c["total"]["played"]) - u(&b["total"]["played"]));
        let r = call(&mut e.app, "audio.render_offline", json!({"seconds": 1.0 / 60.0, "channels": 2}));
        sec.peak = sec.peak.max(f(&r["peak"]));
        sec.clipped += u(&r["clipped"]);
        energy += r["rms"].as_f64().unwrap().powi(2);
        sec.voices = sec.voices.max(u(&r["voices_before"]));
    }
    sec.strengths = bursts_after(&mut e.app, from).iter().map(|b| f(&b["strength"])).collect();
    let after = stats(&mut e.app);
    sec.bursts = u(&after["total"]["emitted"]) - u(&before["total"]["emitted"]);
    sec.started = u(&after["total"]["played"]) - u(&before["total"]["played"]);
    sec.rms = (energy / 60.0).sqrt();
    sec
}

fn show(name: &str, seconds: &[Second]) {
    let list = |f: &dyn Fn(&Second) -> String| seconds.iter().map(f).collect::<Vec<_>>().join(" ");
    println!("{name}:");
    println!("   bursts/s        {}", list(&|s| s.bursts.to_string()));
    println!("   sounds/s        {}", list(&|s| s.started.to_string()));
    println!("   mean strength   {}", list(&|s| format!("{:.3}", s.mean())));
    println!("   loudest         {}", list(&|s| format!("{:.3}", s.loudest())));
    println!("   output peak     {}", list(&|s| format!("{:.3}", s.peak)));
    println!("   output rms      {}", list(&|s| format!("{:.4}", s.rms)));
    println!("   voices (most)   {}", list(&|s| s.voices.to_string()));
    println!(
        "   most in a tick / frame  {} / {}; clipped {}",
        seconds.iter().map(|s| s.most_in_a_tick).max().unwrap(),
        seconds.iter().map(|s| s.most_in_a_frame).max().unwrap(),
        seconds.iter().map(|s| s.clipped).sum::<u64>()
    );
}

/// The four running machines of effect.md for 20 s each (the first six seconds are the ones
/// tests/effect.rs pins): a gear train at 3 and at 10 rad/s, a rover on the bare bench and
/// one through 86 marbles, both turning round every 3 s. Run once for the two tests below.
fn machines() -> &'static [(&'static str, Vec<Second>)] {
    static RUNS: std::sync::OnceLock<Vec<(&'static str, Vec<Second>)>> = std::sync::OnceLock::new();
    RUNS.get_or_init(|| {
        let mut runs = Vec::new();
        for (name, speed) in [("gear train at 3 rad/s", 3.0f32), ("gear train at 10 rad/s", 10.0)] {
            let mut e = workshop();
            gear_train(&mut e.app, speed);
            play(&mut e, 60);
            runs.push((name, (0..20).map(|_| second(&mut e)).collect::<Vec<Second>>()));
        }
        {
            let mut e = workshop();
            let pins = build_rover(&mut e.app, [-0.12, 0.05]);
            drive(&mut e.app, pins, -5.0);
            play(&mut e, 60);
            let mut secs = Vec::new();
            for (dir, n) in [(-5.0f32, 2), (5.0, 3), (-5.0, 3), (5.0, 3), (-5.0, 3), (5.0, 3), (-5.0, 3)] {
                drive(&mut e.app, pins, dir);
                secs.extend((0..n).map(|_| second(&mut e)));
            }
            runs.push(("rover on the bench", secs));
        }
        {
            let mut e = engine(None);
            step(&mut e.app, 90);
            pour_marbles(&mut e.app);
            step(&mut e.app, 150);
            let pins = build_rover(&mut e.app, [-0.12, 0.085]);
            step(&mut e.app, 60);
            let mut secs = Vec::new();
            for (dir, n) in [(-5.0f32, 3), (5.0, 3), (-5.0, 3), (5.0, 3), (-5.0, 3), (5.0, 3), (-5.0, 2)] {
                drive(&mut e.app, pins, dir);
                secs.extend((0..n).map(|_| second(&mut e)));
            }
            runs.push(("rover through 86 marbles", secs));
        }
        for (name, secs) in &runs {
            show(name, secs);
        }
        runs
    })
}

/// The running machines for 20 s: within the bounds effect.md asserts for every second (a
/// gear train at most 40 bursts and 20 sounds, the rover on the bench at most 12, through the
/// marbles 10..200 bursts and at most 60 sounds), the first six seconds as tests/effect.rs
/// pins them, and what the mixer puts out: nothing over full scale, every second's peak under
/// the limiter's knee (0.75), never more than 64 voices, 64 bursts kept of a tick or 12 sounds
/// started in a frame.
#[test]
fn machines_stay_within_the_asserted_bounds_for_twenty_seconds() {
    let runs = machines();
    // tests/effect.rs GOLDEN_RATES
    let pinned: [(&[u64], &[u64]); 4] = [
        (&[0, 0, 0, 0, 0, 0], &[0, 0, 0, 0, 0, 0]),
        (&[18, 16, 20, 16, 14, 16], &[9, 8, 10, 8, 7, 8]),
        (&[0, 0, 0, 0, 0], &[0, 0, 0, 0, 0]),
        (&[116, 92, 110, 90, 110, 114], &[28, 20, 33, 28, 29, 29]),
    ];
    let bounds: [(u64, u64, u64); 4] = [(0, 40, 20), (4, 40, 20), (0, 12, 12), (10, 200, 60)];
    let mut wrong = Vec::new();
    for (((name, secs), (bursts, started)), (least, most, most_sounds)) in runs.iter().zip(pinned).zip(bounds) {
        let got: (Vec<u64>, Vec<u64>) = (secs.iter().map(|s| s.bursts).collect(), secs.iter().map(|s| s.started).collect());
        if got.0[..bursts.len()] != *bursts || got.1[..started.len()] != *started {
            wrong.push(format!(
                "{name}: the first seconds are {:?} / {:?}, tests/effect.rs pins {bursts:?} / {started:?}",
                &got.0[..bursts.len()],
                &got.1[..started.len()]
            ));
        }
        for (i, sec) in secs.iter().enumerate() {
            if !(sec.bursts >= least && sec.bursts <= most && sec.started <= most_sounds) {
                wrong.push(format!(
                    "{name}, second {i}: {} bursts, {} sounds (asserted: {least}..{most} bursts, at most {most_sounds} sounds)",
                    sec.bursts, sec.started
                ));
            }
            if sec.clipped != 0 || sec.peak >= 0.75 || sec.voices > 64 || sec.most_in_a_tick > 64 || sec.most_in_a_frame > 12 {
                wrong.push(format!(
                    "{name}, second {i}: peak {}, {} clipped, {} voices, {} bursts in a tick, {} sounds in a frame",
                    sec.peak, sec.clipped, sec.voices, sec.most_in_a_tick, sec.most_in_a_frame
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// effect.md's table "Running machine" is these machines over 20 s:
/// - gear train at 3 rad/s: 0..2 bursts and 0..1 sounds a second;
/// - gear train at 10 rad/s: 14..20 bursts (strengths 0.04..0.31) and 7..10 sounds a second;
/// - rover driving on the bench: 0;
/// - rover ploughing through a pile of 86 marbles: 86..164 bursts and 20..41 sounds.
#[test]
fn the_running_machines_of_the_doc_are_the_machines_measured_over_twenty_seconds() {
    let runs = machines();
    let mut wrong = Vec::new();
    let range = |secs: &[Second], f: &dyn Fn(&Second) -> u64| (secs.iter().map(f).min().unwrap(), secs.iter().map(f).max().unwrap());
    let strengths = |secs: &[Second]| {
        let all: Vec<f32> = secs.iter().flat_map(|s| s.strengths.iter().copied()).collect();
        let lo = if all.is_empty() { 0.0 } else { all.iter().fold(f32::MAX, |m, x| m.min(*x)) };
        (lo, all.iter().fold(0.0f32, |m, x| m.max(*x)), all.iter().sum::<f32>() / all.len().max(1) as f32, all.len())
    };
    /// A row of effect.md: bursts a second from..to, sounds a second from..to, the strengths.
    type Row = (u64, u64, u64, u64, Option<(f32, f32)>);
    let doc: [Row; 4] = [(0, 2, 0, 1, None), (14, 20, 7, 10, Some((0.04, 0.31))), (0, 0, 0, 0, None), (86, 164, 20, 41, None)];
    for ((name, secs), (b0, b1, s0, s1, st)) in runs.iter().zip(doc) {
        let (b, sd) = (range(secs, &|s| s.bursts), range(secs, &|s| s.started));
        let (lo, hi, mean, n) = strengths(secs);
        println!(
            "{name}: bursts a second {}..{}, sounds a second {}..{}; {n} bursts of strength {lo:.3}..{hi:.3}, mean {mean:.3}; output peak {:.3}",
            b.0,
            b.1,
            sd.0,
            sd.1,
            secs.iter().fold(0.0f32, |m, s| m.max(s.peak))
        );
        if b.0 < b0 || b.1 > b1 || sd.0 < s0 || sd.1 > s1 {
            wrong.push(format!(
                "{name}: {}..{} bursts and {}..{} sounds a second over 20 s; effect.md says {b0}..{b1} and {s0}..{s1}",
                b.0, b.1, sd.0, sd.1
            ));
        }
        if let Some((d0, d1)) = st
            && (lo < d0 - 0.005 || hi > d1 + 0.005)
        {
            let over = secs.iter().flat_map(|s| s.strengths.iter()).filter(|x| **x > d1 + 0.005).count();
            wrong.push(format!("{name}: strengths {lo:.3}..{hi:.3} (mean {mean:.3}; {over} of {n} over {d1}); effect.md says {d0}..{d1}"));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ (3) heaps

/// What a scene did since `before`: (emitted, played, merged, capped, dropped, voices stolen).
fn since(e: &mut Engine, before: &Value) -> (u64, u64, u64, u64, u64, u64) {
    let after = stats(&mut e.app);
    let more = |k: &str| u(&after["total"][k]) - u(&before["total"][k]);
    let stolen = u(&call(&mut e.app, "audio.status", json!({}))["stats"]["stolen"]);
    (more("emitted"), more("played"), more("merged"), more("capped"), more("dropped"), stolen)
}

/// 30 parts dropped at once (ten kinds, three rows above the bench), 30 weights let go from
/// 30 heights so that one lands in almost every tick, and 15 marbles with 15 weights from one
/// height: the caps hold (64 bursts of a tick, 12 sounds of a frame; neither is reached), no
/// voice is stolen, nothing is over full scale and the mix stays under the limiter's knee
/// (0.75; measured 0.676, 0.716 and 0.361). The third heap is the documented limit in numbers:
/// 30 parts that land in one tick are three sounds (one clink, one clank, one knock).
#[test]
fn a_heap_of_thirty_keeps_the_caps_and_stays_under_the_knee() {
    let kinds = ["weight", "marble", "gear_12", "block", "wheel", "drum", "screw", "rod_5", "gear_20", "anchor"];
    let mut wrong = Vec::new();
    for scene in ["thirty mixed parts at once", "thirty weights, one after the other", "thirty marbles and weights from one height"] {
        let mut e = workshop();
        let app = &mut e.app;
        for i in 0..30usize {
            let x = -0.22 + 0.44 * (i % 10) as f32 / 9.0;
            match scene {
                "thirty mixed parts at once" => {
                    spawn_forced(app, kinds[i % 10], [x, 0.10 + 0.05 * (i / 10) as f32], 1);
                }
                "thirty weights, one after the other" => {
                    spawn_forced(app, "weight", [x, 0.12 + 0.05 * (i / 10) as f32 + 0.004 * (i % 10) as f32], 1 + (i / 10) as i32);
                }
                _ => {
                    spawn_forced(app, if i % 2 == 0 { "marble" } else { "weight" }, [x, 0.15], 1 + (i / 10) as i32);
                }
            }
        }
        let before = stats(&mut e.app);
        let secs: Vec<Second> = (0..5).map(|_| second(&mut e)).collect();
        show(scene, &secs);
        let (emitted, played, merged, capped, dropped, stolen) = since(&mut e, &before);
        println!("   emitted {emitted} played {played} merged {merged} capped {capped} dropped {dropped}; voices stolen {stolen}");
        let peak = secs.iter().fold(0.0f32, |m, s| m.max(s.peak));
        let most = (
            secs.iter().map(|s| s.most_in_a_tick).max().unwrap(),
            secs.iter().map(|s| s.most_in_a_frame).max().unwrap(),
            secs.iter().map(|s| s.voices).max().unwrap(),
        );
        if !(emitted >= 60 && played >= 3 && emitted == played + merged) {
            wrong.push(format!("{scene}: emitted {emitted}, played {played}, merged {merged}"));
        }
        if most.0 > 64 || most.1 > 12 || most.2 > 64 || capped != 0 || dropped != 0 || stolen != 0 {
            wrong.push(format!(
                "{scene}: {} bursts in a tick, {} sounds in a frame, {} voices, capped {capped}, dropped {dropped}, stolen {stolen}",
                most.0, most.1, most.2
            ));
        }
        if peak >= 0.75 || secs.iter().any(|s| s.clipped != 0) {
            wrong.push(format!("{scene}: the mix peaks at {peak}"));
        }
        if scene.ends_with("one height") && !(secs[0].most_in_a_tick == 60 && played == 3) {
            wrong.push(format!("{scene}: {} bursts in a tick, {played} sounds", secs[0].most_in_a_tick));
        }
        if secs[2..].iter().any(|s| s.bursts != 0) {
            wrong.push(format!("{scene}: still bursts after two seconds"));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The level budget keeps what a frame starts under the limiter (each effect is levelled
/// alone: an impact near 0.2, a destruction up to 0.38). Two scenes a player makes:
/// - 30 heavy parts of five kinds (weights, wheels, large gears, long rods, drums) let go from
///   0.26 to 0.35 m, landing over a few frames;
/// - five resting parts of five materials destroyed in one tick (`body.destroy`), over 24
///   draws of the variants.
///
/// The mix stays under the knee of the limiter (0.75; measured 0.638 and 0.416) and no sample
/// is over full scale.
#[test]
fn a_heavy_heap_and_five_destroyed_parts_stay_under_the_knee() {
    let mut wrong = Vec::new();
    {
        let mut e = workshop();
        let kinds = ["weight", "wheel", "gear_32", "rod_11", "drum"];
        for i in 0..30usize {
            let x = -0.22 + 0.44 * (i % 10) as f32 / 9.0;
            spawn_forced(&mut e.app, kinds[i % 5], [x, 0.26 + 0.003 * i as f32], 1 + (i / 10) as i32);
        }
        let before = stats(&mut e.app);
        let secs: Vec<Second> = (0..4).map(|_| second(&mut e)).collect();
        show("30 heavy parts of five kinds, one after the other", &secs);
        let (emitted, played, merged, capped, dropped, stolen) = since(&mut e, &before);
        println!("   emitted {emitted} played {played} merged {merged} capped {capped} dropped {dropped}; voices stolen {stolen}");
        let peak = secs.iter().fold(0.0f32, |m, s| m.max(s.peak));
        if peak >= 0.75 || secs.iter().any(|s| s.clipped != 0) {
            wrong.push(format!(
                "30 heavy parts: the mix peaks at {peak:.3} (rms {:.4} in the loudest second, {} voices at most), over the knee of the limiter (0.75); {} samples over full scale",
                secs.iter().fold(0.0f64, |m, s| m.max(s.rms)),
                secs.iter().map(|s| s.voices).max().unwrap(),
                secs.iter().map(|s| s.clipped).sum::<u64>()
            ));
        }
    }
    {
        let mut e = workshop();
        let kinds = ["weight", "gear_20", "wheel", "block", "marble"];
        let rests: Vec<f32> = kinds.iter().map(|k| rest_height(&mut e, k)).collect();
        let (mut worst, mut over_knee, mut over_full, mut most_clipped) = (0.0f32, 0, 0, 0u64);
        let rounds = 24u64;
        for round in 0..rounds {
            reset(&mut e);
            let parts: Vec<Entity> = kinds
                .iter()
                .zip(&rests)
                .enumerate()
                .map(|(i, (k, rest))| spawn_forced(&mut e.app, k, [-0.1 + 0.05 * i as f32, rest + 0.0002], 1))
                .collect();
            // another tick each round: other variants and jitter
            play(&mut e, 40 + round);
            call(&mut e.app, "audio.stop", json!({"all": true}));
            call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
            let from = last(&mut e.app);
            for p in &parts {
                call(&mut e.app, "body.destroy", json!({"entity": p}));
            }
            step(&mut e.app, 1);
            frame(&mut e);
            let b = bursts_after(&mut e.app, from);
            let played = b.iter().filter(|b| b["source"] == "destroyed" && b["outcome"] == "played").count();
            assert_eq!(played, 5, "five destroyed parts are five sounds: {b:?}");
            let r = call(&mut e.app, "audio.render_offline", json!({"seconds": 2.0, "channels": 2}));
            let (peak, clipped) = (f(&r["peak"]), u(&r["clipped"]));
            worst = worst.max(peak);
            over_knee += usize::from(peak >= 0.75);
            over_full += usize::from(clipped > 0);
            most_clipped = most_clipped.max(clipped);
        }
        println!(
            "five parts of five materials destroyed in one tick, {rounds} draws: worst peak {worst:.3}; over the knee in {over_knee}, over full scale in {over_full} (at most {most_clipped} samples)"
        );
        if over_knee > 0 {
            wrong.push(format!(
                "five parts of five materials destroyed in one tick: the mix is over the knee of the limiter in {over_knee} of {rounds} draws and over full scale in {over_full} (worst peak {worst:.3}, at most {most_clipped} samples over 1.0)"
            ));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ (3) frames and ticks

/// 24 marbles, each let go a little higher than the one before (so they land in every place
/// of a frame's ticks), with the engine running by its own clock: `frame_dt` seconds of real
/// time a frame at `timescale`. Returns the most ticks a frame ran and, for each marble, what
/// became of its burst.
fn drops_by_the_clock(timescale: f64, frame_dt: f64) -> (u64, Vec<String>) {
    let mut e = workshop();
    call(&mut e.app, "sim.set", json!({"timescale": timescale}));
    let (mut ticks_a_frame, mut outcomes) = (0u64, Vec::new());
    for k in 0..24 {
        reset(&mut e);
        let from = last(&mut e.app);
        let marble = spawn(&mut e.app, "marble", [0.0, 0.09 + 0.004 * k as f32], 1);
        call(&mut e.app, "sim.resume", json!({}));
        let until = e.app.world.tick + 60;
        while e.app.world.tick < until {
            let t = e.app.world.tick;
            assert_eq!(e.frame(frame_dt), Step::Continue);
            ticks_a_frame = ticks_a_frame.max(e.app.world.tick - t);
        }
        call(&mut e.app, "sim.pause", json!({}));
        // one more frame: whatever still waits is decided
        frame(&mut e);
        let mine: Vec<String> = bursts_after(&mut e.app, from)
            .iter()
            .filter(|b| b.get("entity").is_some_and(|x| ent(x) == marble))
            .map(|b| s(&b["outcome"]).to_string())
            .collect();
        assert_eq!(mine.len(), 1, "one burst of the marble: {mine:?}");
        outcomes.push(mine[0].clone());
    }
    (ticks_a_frame, outcomes)
}

/// With one or two ticks a frame every hit is heard: 60 and 30 frames a second, and the
/// editor's Speed at 2.
#[test]
fn every_hit_is_heard_at_sixty_and_at_thirty_frames_a_second() {
    for (name, timescale, frame_dt, ticks) in [
        ("60 frames a second", 1.0f64, 0.0167f64, 1u64),
        ("30 frames a second", 1.0, 0.0334, 2),
        ("Speed 2 at 60 frames a second", 2.0, 0.0167, 2),
    ] {
        let (most, outcomes) = drops_by_the_clock(timescale, frame_dt);
        let heard = outcomes.iter().filter(|o| *o == "played").count();
        println!("{name}: up to {most} ticks a frame; {heard} of 24 drops heard");
        assert_eq!((most, heard), (ticks, 24), "{name}: {outcomes:?}");
    }
}

/// A frame hears the bursts of every tick it ran (effect.md, "Presentation", rule 1): up to 8
/// ticks (`max_ticks_per_update`), as many as a frame runs when the display is slower than 30
/// frames a second or the editor's Speed slider (0.05..4) is over 2. Of 24 marble drops all 24
/// are heard at 20 and at 15 frames a second and at Speed 3 and 4 (when a frame heard two
/// ticks only, 8 to 12 of them were silent).
#[test]
fn every_hit_is_heard_at_twenty_frames_a_second_and_at_speed_four() {
    let mut wrong = Vec::new();
    for (name, timescale, frame_dt) in [
        ("20 frames a second", 1.0f64, 0.0501f64),
        ("15 frames a second", 1.0, 0.0668),
        ("Speed 3 at 60 frames a second", 3.0, 0.0167),
        ("Speed 4 at 60 frames a second", 4.0, 0.0167),
    ] {
        let (most, outcomes) = drops_by_the_clock(timescale, frame_dt);
        let heard = outcomes.iter().filter(|o| *o == "played").count();
        let old = outcomes.iter().filter(|o| *o == "too_old").count();
        println!("{name}: up to {most} ticks a frame; {heard} of 24 drops heard, {old} too_old: {outcomes:?}");
        if heard != 24 {
            wrong.push(format!("{name} ({most} ticks a frame): {heard} of 24 marble drops are heard, {old} are too_old"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ (3) pitch of a pair

/// What a frame did with the bursts since `from`: (effect, entity, strength, pitch, outcome,
/// played pitch) each.
fn decided(app: &mut App, from: u64) -> Vec<(String, Entity, f32, f32, String, f32)> {
    bursts_after(app, from)
        .iter()
        .filter(|b| b.get("entity").is_some())
        .map(|b| {
            (
                s(&b["effect"]).to_string(),
                ent(&b["entity"]),
                f(&b["strength"]),
                f(&b["pitch"]),
                s(&b["outcome"]).to_string(),
                b.get("played_pitch").map_or(f32::NAN, f),
            )
        })
        .collect()
}

/// A screw (0.44 g; a 2 g screw item until stage 7, both at the band's top pitch) falls on a
/// resting 40 g weight, both steel. Each emits `impact_metal` at its own pitch (1.14 and 0.90), and a frame plays one sound for one effect: of two equally loud
/// bursts the higher, the lighter part's, whichever of the two was spawned first (it was the
/// one with the lower entity id). The same rule lets a wooden block on the wooden bench be
/// heard at its own pitch (1.04 for 6 g) and not as the bench's knock (0.88).
#[test]
fn the_same_hit_sounds_the_same_whichever_part_was_spawned_first() {
    let mut e = workshop();
    let rest = rest_height(&mut e, "weight");
    let mut played = Vec::new();
    for order in ["the weight first", "the screw first"] {
        reset(&mut e);
        let from = last(&mut e.app);
        let (weight, screw) = if order == "the weight first" {
            let w = spawn_forced(&mut e.app, "weight", [0.1, rest + 0.0002], 1);
            (w, spawn_forced(&mut e.app, "screw", [0.1, 0.14], 1))
        } else {
            let sc = spawn_forced(&mut e.app, "screw", [0.1, 0.14], 1);
            (spawn_forced(&mut e.app, "weight", [0.1, rest + 0.0002], 1), sc)
        };
        play(&mut e, 90);
        let all = decided(&mut e.app, from);
        let hit: Vec<_> = all.iter().filter(|b| b.0 == "impact_metal" && (b.1 == weight || b.1 == screw)).collect();
        println!("{order}: {hit:?}");
        assert_eq!(hit.len(), 2, "the screw hits the weight once, each sounds: {all:?}");
        // (Over 0.15 with the 2 g screw item; 0.095 with the screw of stage 7.)
        assert!((hit[0].2 - hit[1].2).abs() < 1e-6 && hit[0].2 > 0.05, "one hit, one strength: {hit:?}");
        let heard: Vec<_> = hit.iter().filter(|b| b.4 == "played").collect();
        assert_eq!(heard.len(), 1, "one sound for the pair: {hit:?}");
        played.push((order, heard[0].2, heard[0].5, if heard[0].1 == weight { "the weight's" } else { "the screw's" }));
    }
    // a wooden block on the wooden bench
    reset(&mut e);
    let from = last(&mut e.app);
    let block = spawn(&mut e.app, "block", [0.0, 0.14], 1);
    play(&mut e, 90);
    let wood: Vec<_> = decided(&mut e.app, from).into_iter().filter(|b| b.0 == "impact_wood").collect();
    println!("a block on the bench: {wood:?}");
    let block_heard = wood.iter().any(|b| b.1 == block && b.4 == "played");
    let ratio = played[0].2.max(played[1].2) / played[0].2.min(played[1].2);
    println!(
        "{played:?}: the pitch played is {ratio:.2} apart; the block's own pitch is {}",
        if block_heard { "heard" } else { "never heard (merged into the bench's knock)" }
    );
    assert!((played[0].1 - played[1].1).abs() < 0.02, "the two orders are the same hit: {played:?}");
    assert_eq!((played[0].3, played[1].3), ("the screw's", "the screw's"), "the lighter part is the one heard");
    assert!(block_heard, "the block is lighter than the bench: its own pitch is heard");
    // the jitter of impact_metal is 6 % either way: two takes of one hit differ by 1.13 at most
    assert!(
        ratio < 1.15,
        "one hit of a 0.44 g screw on a 40 g weight (strength {:.3}) is played at pitch {:.3} ({}) with {} and at {:.3} ({}) with {}: {ratio:.2} apart",
        played[0].1,
        played[0].2,
        played[0].3,
        played[0].0,
        played[1].2,
        played[1].3,
        played[1].0
    );
}

// ------------------------------------------------------------------------------------ (4) the point play

/// One burst of `effect` at `at` on `layer`: what `effect.recent` says of it (outcome, gain),
/// the pan of its voice, and the rms of the left and the right channel over 1 s.
fn hear_at(e: &mut Engine, effect: &str, at: [f32; 2], layer: i32) -> (String, f32, f32, f64, f64) {
    call(&mut e.app, "audio.stop", json!({"all": true}));
    call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
    let from = last(&mut e.app);
    call(&mut e.app, "effect.emit", json!({"effect": effect, "pos": at, "layer": layer, "strength": 1.0}));
    frame(e);
    let b = bursts_after(&mut e.app, from);
    let outcome = s(&b[0]["outcome"]).to_string();
    let gain = b[0].get("gain").map_or(f32::NAN, f);
    let voices = call(&mut e.app, "audio.voices", json!({}));
    let pan = voices["voices"].as_array().unwrap().first().map_or(f32::NAN, |v| f(&v["pan"]));
    let (l, r, _) = render_lr(&mut e.app, 1.0);
    (outcome, gain, pan, rms_of(&l), rms_of(&r))
}

/// The point play with the workshop's listener (the camera entity at [0, 0.12]: range 5 m,
/// inner 1 m, pan_width 0.5 m), through emit, a frame and the offline mixer:
/// - across the bench (x -0.27 .. 0.27) the pan is x / 0.5: left of the middle the left
///   channel is the louder one, the far channel falls to 0.46 of the near one at the ends
///   (6.7 dB), the near one stays at full level, so the two together lose 2.2 dB there;
/// - the whole bench is within `inner`: full volume; beyond 1 m the gain is ((5 - d) / 4)²
///   and the level follows it; at 5 m and beyond nothing is started;
/// - a depth layer changes nothing (documented: layers do not attenuate);
/// - a listener that moves while a sound plays leaves that sound where it was heard from
///   (documented), and the next hit is heard from the new place;
/// - without a listener a hit plays in the middle at full volume wherever it is (documented).
#[test]
fn the_point_play_with_the_workshops_listener() {
    let mut e = workshop();
    let cam = e.app.world.find_by_name("camera")[0];
    let listener = call(&mut e.app, "entity.get", json!({"entity": cam}))["components"]["audio.Listener"].clone();
    println!("listener: {listener} at {:?}", pos_of(&e.app, cam));
    assert_eq!(
        (f(&listener["range"]), f(&listener["inner"]), f(&listener["pan_width"]), pos_of(&e.app, cam)),
        (5.0, 1.0, 0.5, [0.0, 0.12])
    );
    let probe = single(&mut e.app, "impact_metal", 0);
    let (_, _, _, l0, r0) = hear_at(&mut e, &probe, [0.0, 0.0], 0);
    assert!(l0 > 0.01 && l0 == r0, "the middle of the bench is in the middle: {l0} {r0}");
    let mut wrong = Vec::new();
    println!("| x m | outcome | gain | pan | rms left | rms right | far / near | power against the middle dB |");
    for x in [-0.27f32, -0.2, -0.135, -0.05, 0.0, 0.05, 0.135, 0.2, 0.27] {
        let (o, gain, pan, l, r) = hear_at(&mut e, &probe, [x, 0.0], 0);
        let (near, far) = if x < 0.0 { (l, r) } else { (r, l) };
        println!(
            "| {x} | {o} | {gain:.4} | {pan:.3} | {l:.5} | {r:.5} | {:.3} | {:.2} |",
            far / near,
            10.0 * ((l * l + r * r) / (l0 * l0 + r0 * r0)).log10()
        );
        let fine = o == "played"
            && gain == 1.0
            && (pan - x / 0.5).abs() < 1e-5
            && (near / l0 - 1.0).abs() < 1e-4
            && (far / near - (1.0 - (x as f64 / 0.5).abs())).abs() < 1e-3
            && (x == 0.0 || (x < 0.0) == (l > r));
        if !fine {
            wrong.push(format!("x {x}: {o}, gain {gain}, pan {pan}, rms {l} / {r}"));
        }
    }
    println!("| distance m | outcome | gain | rule ((5 - d) / 4)^2 | pan | rms left | rms right |");
    for d in [0.5f32, 1.0, 1.5, 2.0, 3.0, 4.0, 4.9, 5.0, 6.0] {
        // straight up from the listener, so the pan stays in the middle
        let (o, gain, pan, l, r) = hear_at(&mut e, &probe, [0.0, 0.12 + d], 0);
        let rule = if d <= 1.0 {
            1.0
        } else if d >= 5.0 {
            0.0
        } else {
            ((5.0 - d) / 4.0).powi(2)
        };
        println!("| {d} | {o} | {gain:.4} | {rule:.4} | {pan:.3} | {l:.5} | {r:.5} |");
        let fine = if d >= 5.0 {
            o == "inaudible" && gain == 0.0 && l == 0.0 && r == 0.0
        } else {
            // (the level is read from a 16-bit WAV: 5e-5 of the full level is its last bit)
            o == "played" && (gain - rule).abs() < 1e-4 && pan == 0.0 && l == r && (l / l0 - gain as f64).abs() < 0.002 * gain as f64 + 5e-5
        };
        if !fine {
            wrong.push(format!("{d} m away: {o}, gain {gain} (rule {rule}), pan {pan}, rms {l} / {r}"));
        }
    }
    let flat = hear_at(&mut e, &probe, [0.1, 0.0], 0);
    for layer in [1, 4, 7] {
        let on = hear_at(&mut e, &probe, [0.1, 0.0], layer);
        println!("layer {layer}: {} gain {} pan {:.3} rms {:.5} / {:.5}", on.0, on.1, on.2, on.3, on.4);
        if on != flat {
            wrong.push(format!("layer {layer}: {on:?}, layer 0: {flat:?}"));
        }
    }
    // a listener moved while a sound plays: the sound stays where it was heard from
    let glass = single(&mut e.app, "destroy_glass", 0);
    {
        call(&mut e.app, "audio.stop", json!({"all": true}));
        call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
        call(&mut e.app, "effect.emit", json!({"effect": glass, "pos": [0.27, 0.0], "strength": 1.0}));
        frame(&mut e);
        let (l1, r1, _) = render_lr(&mut e.app, 0.1);
        call(&mut e.app, "entity.patch", json!({"entity": cam, "component": "core.Transform2D", "pointer": "/pos", "value": [3.0, 0.12]}));
        frame(&mut e);
        let v = call(&mut e.app, "audio.voices", json!({}));
        let (l2, r2, _) = render_lr(&mut e.app, 0.3);
        let (before, after) = (rms_of(&l1) / rms_of(&r1), rms_of(&l2) / rms_of(&r2));
        println!(
            "listener moved 3 m to the right 0.1 s into a shatter at x 0.27: left/right {before:.3} before, {after:.3} after; the voice's pan {}",
            v["voices"][0]["pan"]
        );
        if !((before - 0.46).abs() < 1e-3 && (after - 0.46).abs() < 1e-3 && (f(&v["voices"][0]["pan"]) - 0.54).abs() < 1e-5) {
            wrong.push(format!("a listener moved mid-sound: left/right {before} before, {after} after, voice {}", v["voices"][0]));
        }
        let (o, gain, pan, l, r) = hear_at(&mut e, &probe, [0.27, 0.0], 0);
        println!("   a new hit at x 0.27 after the move: {o} gain {gain:.4} pan {pan:.3} rms {l:.5} / {r:.5}");
        // 2.73 m to the left of the listener now (and 0.12 m below it)
        let d = (2.73f32 * 2.73 + 0.12 * 0.12).sqrt();
        if !(o == "played" && (gain - ((5.0 - d) / 4.0).powi(2)).abs() < 1e-4 && pan == -1.0 && r == 0.0 && l > 0.0) {
            wrong.push(format!("a hit after the listener moved: {o}, gain {gain}, pan {pan}, rms {l} / {r}"));
        }
        call(&mut e.app, "entity.patch", json!({"entity": cam, "component": "core.Transform2D", "pointer": "/pos", "value": [0.0, 0.12]}));
    }
    // no listener at all
    call(&mut e.app, "entity.remove", json!({"entity": cam, "components": ["audio.Listener"]}));
    for at in [[0.27f32, 0.0], [100.0, 0.0], [-900000.0, 0.0]] {
        let (o, gain, pan, l, r) = hear_at(&mut e, &probe, at, 0);
        println!("without a listener, a hit at {at:?}: {o} gain {gain} pan {pan:.3} rms {l:.5} / {r:.5}");
        if !(o == "played" && gain == 1.0 && pan == 0.0 && l == l0 && r == r0) {
            wrong.push(format!("without a listener, a hit at {at:?}: {o}, gain {gain}, pan {pan}, rms {l} / {r}"));
        }
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
}
