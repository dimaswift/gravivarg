//! gv_audio integration tests: run natively (`cargo test -p gv_audio`) and as wasm under node
//! (`cargo wtest -p gv_audio`). The golden render hash must be identical on both.
use gv_assets::{Assets, AssetsPlugin};
use gv_audio::{AudioPlugin, Emitter, Listener, sound};
use gv_core::{App, Signal, Stage, Transform2D, Value, json};

/// Offline render of the fixed scene in `golden_scene`. Same value natively and in wasm.
const GOLDEN_RENDER_HASH: &str = "1ef515a180be6acf/68653562f251f6e1";

fn app() -> App {
    let mut app = App::new();
    app.add_plugin(AssetsPlugin { roots: vec![] });
    app.add_plugin(AudioPlugin::default());
    app
}

fn sine_wav(rate: u32, freq: f32, secs: f32) -> Vec<u8> {
    let n = (rate as f32 * secs) as usize;
    let s: Vec<f32> = (0..n)
        .flat_map(|i| {
            let v = gv_audio::dmath::sin_turns(freq * i as f32 / rate as f32) * 0.4;
            [v, -v]
        })
        .collect();
    sound::encode_wav16(2, rate, &s)
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn err(app: &mut App, m: &str, p: Value) -> gv_core::ApiError {
    match app.call(m, p) {
        Ok(v) => panic!("{m} should fail, got {v}"),
        Err(e) => {
            assert!(e.data.get("hint").is_some(), "{m}: error without hint: {e}");
            e
        }
    }
}

fn golden_scene() -> Value {
    let mut app = app();
    app.world.runtime_mut::<Assets>().unwrap().insert_bytes("test:/sfx/tone.wav", sine_wav(22_050, 440.0, 0.5)).unwrap();
    call(&mut app, "audio.play", json!({"sound": "synth:clank?freq=300&decay=0.3", "volume": 0.8, "pan": -0.4}));
    call(&mut app, "audio.play", json!({"sound": "synth:motor?rpm=1500", "volume": 0.5}));
    call(&mut app, "audio.play", json!({"sound": "test:/sfx/tone.wav", "pitch": 1.5, "pan": 0.6, "bus": "music"}));
    call(&mut app, "audio.play", json!({"sound": "synth:ratchet?clicks=6", "bus": "ui"}));
    call(&mut app, "audio.set_bus", json!({"bus": "music", "volume": 0.7}));
    let r1 = call(&mut app, "audio.render_offline", json!({"seconds": 0.25}));
    call(&mut app, "audio.set_voice", json!({"voice": 2, "pitch": 1.3}));
    call(&mut app, "audio.stop", json!({"voice": 1, "fade": 0.05}));
    let r2 = call(&mut app, "audio.render_offline", json!({"seconds": 0.75, "channels": 1}));
    json!({"first": r1, "second": r2})
}

#[test]
fn offline_render_is_deterministic_and_matches_golden() {
    let a = golden_scene();
    let b = golden_scene();
    assert_eq!(a, b, "two identical runs rendered different audio");
    assert_eq!(a["first"]["voices_before"], 4);
    assert_eq!(a["first"]["frames"], 12_000);
    assert_eq!(a["second"]["frames"], 36_000);
    assert!(a["first"]["peak"].as_f64().unwrap() > 0.1, "{a}");
    assert!(a["first"]["peak"].as_f64().unwrap() <= 1.0);
    // clank stopped, ratchet and the 0.33 s tone finished; motor loops on
    assert_eq!(a["second"]["voices_after"], 1, "{a}");
    let combined = format!("{}/{}", a["first"]["hash"].as_str().unwrap(), a["second"]["hash"].as_str().unwrap());
    eprintln!("golden render hash: {combined}");
    assert_eq!(combined, GOLDEN_RENDER_HASH, "audio render differs from the golden value (native vs wasm drift?)");
}

#[test]
fn voices_end_and_status_reports() {
    let mut app = app();
    let r = call(&mut app, "audio.play", json!({"sound": "synth:click"}));
    assert_eq!(r["state"], "playing");
    assert_eq!(r["loop"], false);
    let m = call(&mut app, "audio.play", json!({"sound": "synth:motor"}));
    assert_eq!(m["loop"], true, "motor loops by default");
    assert_eq!(call(&mut app, "audio.voices", json!({}))["count"], 2);
    call(&mut app, "audio.render_offline", json!({"seconds": 0.5}));
    let v = call(&mut app, "audio.voices", json!({}));
    assert_eq!(v["count"], 1, "{v}");
    assert_eq!(v["voices"][0]["sound"], m["sound"]);
    assert!(v["voices"][0]["elapsed_s"].as_f64().unwrap() > 0.49);
    let st = call(&mut app, "audio.stop", json!({"sound": "synth:motor"}));
    assert_eq!(st["stopped"], json!([m["voice"]]));
    call(&mut app, "audio.render_offline", json!({"seconds": 0.1}));
    let s = call(&mut app, "audio.status", json!({}));
    assert_eq!(s["voices"], 0, "{s}");
    assert_eq!(s["stats"]["finished"], 1);
    assert_eq!(s["stats"]["stopped"], 1);
    assert_eq!(s["output"]["backend"], "none");
    assert_eq!(s["sounds"]["ready"], 2);
    let sounds = call(&mut app, "audio.sounds", json!({}));
    assert_eq!(sounds.as_array().unwrap().len(), 2);
    assert!(call(&mut app, "audio.synths", json!({})).as_array().unwrap().len() >= 6);
}

#[test]
fn wav_output_roundtrips() {
    let mut app = app();
    call(&mut app, "audio.play", json!({"sound": "synth:tone?freq=1000&dur=0.1&gain=0.5"}));
    let r = call(&mut app, "audio.render_offline", json!({"seconds": 0.2, "wav": true, "sample_rate": 16000}));
    assert_eq!(r["sample_rate"], 16000);
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(r["wav_base64"].as_str().unwrap()).unwrap();
    let d = sound::decode(&bytes).unwrap();
    assert_eq!((d.channels, d.rate, d.frames()), (2, 16000, 3200));
    let peak = d.samples.iter().fold(0.0f32, |a, x| a.max(x.abs()));
    assert!((peak - 0.5).abs() < 0.02, "peak {peak}");
}

#[test]
fn decoders_read_test_files() {
    let ogg = sound::decode(include_bytes!("data/test.ogg")).unwrap();
    assert_eq!((ogg.channels, ogg.rate), (2, 44_100));
    assert!((1.9..2.1).contains(&ogg.duration_s()), "{}", ogg.duration_s());
    assert!(ogg.samples.iter().any(|x| x.abs() > 0.05));
    let qoa = sound::decode(include_bytes!("data/test.qoa")).unwrap();
    assert_eq!((qoa.channels, qoa.rate, qoa.frames()), (2, 44_100, 10_240));
    assert!(qoa.samples.iter().any(|x| x.abs() > 0.01));
    // through the asset system
    let mut app = app();
    {
        let mut a = app.world.runtime_mut::<Assets>().unwrap();
        a.insert_bytes("test:/a.ogg", include_bytes!("data/test.ogg").to_vec()).unwrap();
        a.insert_bytes("test:/a.qoa", include_bytes!("data/test.qoa").to_vec()).unwrap();
        a.insert_bytes("test:/bad.wav", b"RIFF....WAVEnope".to_vec()).unwrap();
    }
    let l = call(&mut app, "audio.load", json!({"sounds": ["test:/a.ogg", "test:/a.qoa", "test:/bad.wav", "synth:nope"]}));
    assert_eq!(l[0]["state"], "ready");
    assert_eq!(l[1]["state"], "ready");
    assert_eq!(l[2]["state"], "failed");
    assert_eq!(l[3]["state"], "failed");
    assert!(l[3]["hint"].as_str().unwrap().contains("clank"), "{l}");
    // a sound that exists but failed says so (it used to answer "not found")
    let e = err(&mut app, "audio.play", json!({"sound": "test:/bad.wav"}));
    assert_eq!(e.code, gv_core::codes::BAD_STATE);
    assert!(e.message.contains("failed to load") && e.data["error"].is_string(), "{e}");
    // gap-hints: the hint names the exact calls for this file
    let hint = e.data["hint"].as_str().unwrap();
    assert!(
        hint.contains(r#"assets.reload {"path": "test:/bad.wav"}"#) && hint.contains(r#"assets.info {"path": "test:/bad.wav"}"#),
        "{hint}"
    );
    assert!(l[2]["hint"].as_str().unwrap().contains(r#"assets.reload {"path": "test:/bad.wav"}"#), "{l}");
    let sounds = call(&mut app, "audio.sounds", json!({}));
    let bad = sounds.as_array().unwrap().iter().find(|s| s["sound"] == "test:/bad.wav").unwrap();
    assert!(bad["hint"].as_str().unwrap().contains("assets.reload"), "{bad}");
}

#[test]
fn api_errors_are_structured() {
    let mut app = app();
    let e = err(&mut app, "audio.play", json!({"sound": "synth:clonk"}));
    assert!(e.data["hint"].as_str().unwrap().contains("clank"));
    err(&mut app, "audio.play", json!({"sound": "synth:clank?freq=1"}));
    err(&mut app, "audio.play", json!({"sound": "synth:click", "volume": 9}));
    err(&mut app, "audio.play", json!({"sound": "synth:click", "pitch": 0}));
    err(&mut app, "audio.play", json!({"sound": ""}));
    err(&mut app, "audio.play", json!({"sound": "../etc/passwd"}));
    err(&mut app, "audio.play", json!({"sound": "nopkg:/missing.ogg"}));
    err(&mut app, "audio.play", json!({"sound": "synth:click", "bus": "loud"}));
    err(&mut app, "audio.play", json!({"sound": "synth:click", "volum": 1}));
    err(&mut app, "audio.stop", json!({}));
    err(&mut app, "audio.stop", json!({"voice": 1, "all": true}));
    err(&mut app, "audio.stop", json!({"voice": 42}));
    err(&mut app, "audio.set_voice", json!({"voice": 42, "volume": 1}));
    err(&mut app, "audio.set_voice", json!({"voice": 42}));
    err(&mut app, "audio.set_bus", json!({"bus": "music", "volume": -1}));
    err(&mut app, "audio.render_offline", json!({"seconds": 0}));
    err(&mut app, "audio.render_offline", json!({"seconds": 61}));
    err(&mut app, "audio.render_offline", json!({"seconds": 20, "wav": true}));
    err(&mut app, "audio.render_offline", json!({"seconds": 1, "channels": 6}));
    err(&mut app, "audio.render_offline", json!({"seconds": 1, "sample_rate": 100}));
    // a device owns the mixer → offline render refuses
    let mixer = gv_audio::take_mixer(&mut app).expect("mixer");
    assert!(gv_audio::take_mixer(&mut app).is_none());
    let e = err(&mut app, "audio.render_offline", json!({"seconds": 1}));
    assert!(e.message.contains("attached"), "{e}");
    drop(mixer);
    gv_audio::detach_output(&mut app);
    call(&mut app, "audio.render_offline", json!({"seconds": 0.01}));
}

fn signal_app(spatial: bool) -> (App, gv_core::Entity) {
    let mut app = app();
    let e = app.world.spawn_named("crate");
    let mut sounds = std::collections::BTreeMap::new();
    sounds.insert("hit".to_string(), "synth:clank?freq=200".to_string());
    sounds.insert("*".to_string(), "synth:click".to_string());
    app.world.insert(e, Emitter { sounds, volume_from: Some("/impulse".into()), volume_scale: 0.5, spatial, ..Default::default() });
    app.world.insert(e, Transform2D { pos: [5.0, 0.0], rot: 0.0 });
    let l = app.world.spawn_named("ears");
    app.world.insert(l, Listener::default());
    app.world.insert(l, Transform2D::default());
    app.add_system(Stage::Tick, "test.signals", 0, move |app| {
        if app.world.tick == 1 {
            for i in 0..5 {
                app.send_event(Signal { entity: e, name: "hit".into(), data: json!({"impulse": i as f64}) });
            }
            app.send_event(Signal { entity: e, name: "scrape".into(), data: json!({"impulse": 0.01}) });
            app.send_event(Signal { entity: e, name: "other".into(), data: json!({}) });
        }
    });
    (app, e)
}

#[test]
fn emitters_turn_signals_into_merged_plays() {
    let (mut app, e) = signal_app(false);
    app.step(3);
    app.run_stage(Stage::Frame);
    let v = call(&mut app, "audio.voices", json!({}));
    // 5 hits merged into one (loudest: impulse 4 × 0.5 → clamped 1); scrape too quiet (0.005 < 0.01);
    // "other" has no impulse → base volume with a warning
    assert_eq!(v["count"], 2, "{v}");
    let hit = v["voices"].as_array().unwrap().iter().find(|x| x["sound"].as_str().unwrap().contains("clank")).unwrap();
    assert_eq!(hit["volume"], 1.0);
    assert_eq!(hit["entity"], json!(e));
    let s = call(&mut app, "audio.status", json!({}));
    assert_eq!(s["stats"]["emitter_plays"], 2, "{s}");
    assert_eq!(s["stats"]["emitter_merged"], 3, "impulse 0 is silent, the other 4 hits merge into 1");
    assert!(s["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("volume_from")), "{s}");
}

#[test]
fn spatial_emitters_pan_and_attenuate() {
    let (mut app, _) = signal_app(true);
    app.step(3);
    let v = call(&mut app, "audio.voices", json!({}));
    let hit = v["voices"].as_array().unwrap().iter().find(|x| x["sound"].as_str().unwrap().contains("clank")).unwrap().clone();
    let pan = hit["pan"].as_f64().unwrap();
    let vol = hit["volume"].as_f64().unwrap();
    assert!((pan - 0.5).abs() < 1e-6, "{hit}");
    let (g, _) = gv_audio::spatialize(&Listener::default(), [0.0, 0.0], [5.0, 0.0]);
    assert!((vol - g as f64).abs() < 1e-6 && vol < 1.0, "{hit}");
}

#[test]
fn suspended_output_skips_emitter_sounds() {
    let (mut app, _) = signal_app(false);
    gv_audio::set_suspended(&mut app, true);
    app.step(3);
    assert_eq!(call(&mut app, "audio.voices", json!({}))["count"], 0);
    assert_eq!(call(&mut app, "audio.status", json!({}))["stats"]["emitter_dropped"], 2);
}

#[test]
fn audio_never_changes_simulation_state() {
    let (mut a, _) = signal_app(true);
    let (mut b, _) = signal_app(true);
    for i in 0..30 {
        a.tick();
        b.tick();
        // only `b` exercises the audio API and the frame system between ticks
        if i % 5 == 0 {
            call(&mut b, "audio.play", json!({"sound": "synth:noise?dur=0.05"}));
            call(&mut b, "audio.render_offline", json!({"seconds": 0.05}));
            b.run_stage(Stage::Frame);
        }
    }
    assert_eq!(a.state_hash_hex(), b.state_hash_hex());
    // the Emitter component survives a snapshot round trip
    let snap = b.snapshot().unwrap();
    b.restore(&snap).unwrap();
    assert_eq!(a.state_hash_hex(), b.state_hash_hex());
}

#[test]
fn virtual_output_advances_on_the_clock() {
    let mut app = app();
    gv_audio::set_virtual_output(&mut app, true);
    call(&mut app, "audio.play", json!({"sound": "synth:click"}));
    assert_eq!(call(&mut app, "audio.status", json!({}))["output"]["backend"], "virtual");
    let t0 = gv_core::perf::now();
    while gv_core::perf::now() - t0 < 0.2 {
        app.run_stage(Stage::Frame);
    }
    assert_eq!(call(&mut app, "audio.voices", json!({}))["count"], 0);
}

#[test]
fn insert_sound_and_custom_keys() {
    let mut app = app();
    let d = gv_audio::SoundData::new(1, 8000, vec![0.25; 800]).unwrap();
    gv_audio::insert_sound(&mut app, "game:beep", d).unwrap();
    let r = call(&mut app, "audio.play", json!({"sound": "game:beep"}));
    assert_eq!(r["duration_s"], 0.1);
    let e = err(&mut app, "audio.play", json!({"sound": "game:bep"}));
    assert_eq!(e.data["similar"], json!(["game:beep"]));
}

fn status(app: &mut App) -> Value {
    call(app, "audio.status", json!({}))
}

/// render-5: synthesized sounds no voice plays leave the bank (over the byte budget at the next
/// frame, otherwise after SOUND_EVICT_FRAMES) and are rendered again on the next play; sounds
/// that voices play are never dropped.
#[test]
fn idle_synth_sounds_are_evicted_and_rendered_again() {
    let mut app = app();
    // a looping motor keeps playing on the music bus throughout
    call(&mut app, "audio.play", json!({"sound": "synth:motor", "bus": "music"}));
    for i in 0..12 {
        call(&mut app, "audio.play", json!({"sound": format!("synth:noise?dur=30&seed={i}")}));
    }
    let s = status(&mut app);
    let each = 30 * 48_000 * 4;
    assert!(s["sounds"]["synth_bytes"].as_u64().unwrap() as usize > gv_audio::SYNTH_BUDGET_BYTES, "{s}");
    app.update(0.0);
    assert_eq!(status(&mut app)["sounds"]["ready"], 13, "playing sounds stay");
    call(&mut app, "audio.stop", json!({"bus": "sfx"}));
    call(&mut app, "audio.render_offline", json!({"seconds": 0.1}));
    app.update(0.0);
    let s = status(&mut app);
    let bytes = s["sounds"]["synth_bytes"].as_u64().unwrap() as usize;
    assert!(bytes <= gv_audio::SYNTH_BUDGET_BYTES, "over budget at once: {s}");
    assert!(bytes >= gv_audio::SYNTH_BUDGET_BYTES - each, "only as many as needed: {s}");
    for _ in 0..gv_audio::SOUND_EVICT_FRAMES + 60 {
        app.update(0.0);
    }
    let s = status(&mut app);
    // only the motor still playing on the music bus is left
    assert_eq!(s["sounds"]["ready"], 1, "{s}");
    assert_eq!(s["stats"]["sounds_evicted"], 12, "{s}");
    let r = call(&mut app, "audio.play", json!({"sound": "synth:noise?dur=30&seed=3"}));
    assert_eq!(r["state"], "playing");
    assert_eq!(status(&mut app)["sounds"]["ready"], 2);
}

/// render-12: a burst of plays between two frames (stealing voices) never loses voice-end
/// events, so the voice mirror and the counters stay exact.
#[test]
fn bursts_of_plays_never_lose_voice_ends() {
    let mut app = app();
    for _ in 0..3000 {
        call(&mut app, "audio.play", json!({"sound": "synth:click"}));
    }
    call(&mut app, "audio.render_offline", json!({"seconds": 2.0}));
    app.update(0.0);
    assert_eq!(call(&mut app, "audio.voices", json!({}))["count"], 0);
    let s = status(&mut app);
    let st = &s["stats"];
    let ended: u64 = ["finished", "stopped", "stolen", "rejected"].iter().map(|k| st[*k].as_u64().unwrap()).sum();
    assert_eq!((st["played"].as_u64(), ended), (Some(3000), 3000), "{s}");
    assert_eq!(s["mixer"]["events_dropped"], 0);
    // a voice id that has ended is an error, never a panic
    let e = err(&mut app, "audio.set_voice", json!({"voice": 5, "pitch": 1.2}));
    assert_eq!(e.code, gv_core::codes::NOT_FOUND);
}

/// gap1-11: asset-backed sounds follow their asset: a hot reload (new generation) is decoded
/// again, a broken sound that is fixed becomes playable; voices keep what they started with.
#[test]
fn reloaded_and_fixed_sounds_are_decoded_again() {
    let mut app = app();
    let put = |app: &mut App, path: &str, bytes: Vec<u8>| {
        app.world.runtime_mut::<Assets>().unwrap().insert_bytes(path, bytes).unwrap();
    };
    put(&mut app, "test:/beep.wav", sine_wav(22_050, 440.0, 0.25));
    put(&mut app, "test:/bad.wav", b"RIFF....WAVEjunk".to_vec());
    let l = call(&mut app, "audio.load", json!({"sounds": ["test:/beep.wav", "test:/bad.wav"]}));
    assert!((l[0]["duration_s"].as_f64().unwrap() - 0.25).abs() < 0.01);
    assert_eq!(l[1]["state"], "failed");
    // replaced (generation 2): audio.load and audio.play see the new data at once
    put(&mut app, "test:/beep.wav", sine_wav(22_050, 440.0, 1.0));
    put(&mut app, "test:/bad.wav", sine_wav(22_050, 330.0, 0.5));
    let l = call(&mut app, "audio.load", json!({"sounds": ["test:/beep.wav", "test:/bad.wav"]}));
    assert!((l[0]["duration_s"].as_f64().unwrap() - 1.0).abs() < 0.01, "{l}");
    assert_eq!(l[1]["state"], "ready", "{l}");
    let v = call(&mut app, "audio.play", json!({"sound": "test:/bad.wav"}));
    assert!((v["duration_s"].as_f64().unwrap() - 0.5).abs() < 0.01);
    // without any audio call: the next frame picks up a hot reload
    put(&mut app, "test:/beep.wav", sine_wav(22_050, 440.0, 0.75));
    app.update(0.0);
    let sounds = call(&mut app, "audio.sounds", json!({}));
    let beep = sounds.as_array().unwrap().iter().find(|s| s["sound"] == "test:/beep.wav").unwrap();
    assert!((beep["duration_s"].as_f64().unwrap() - 0.75).abs() < 0.01, "{beep}");
    // beep twice (bad.wav was retried by audio.load, which loads failed sounds afresh)
    assert_eq!(status(&mut app)["stats"]["sounds_reloaded"], 2);
}

/// gap1-11: a sound whose file was missing at first use loads once the file exists and the
/// asset is reloaded (it used to stay failed for the life of the process).
#[test]
fn missing_sound_file_loads_after_it_is_fixed() {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_audio").join(target).join("fixed");
    let _ = std::fs::remove_dir_all(&root);
    let pkg = root.join("game");
    std::fs::create_dir_all(pkg.join("sfx")).unwrap();
    std::fs::write(pkg.join("package.toml"), "[package]\nid = \"game\"\nversion = \"1.0.0\"\n").unwrap();
    let mut app = App::new();
    app.add_plugin(AssetsPlugin { roots: vec![root] });
    app.add_plugin(AudioPlugin::default());
    app.update(0.0);
    let state = |app: &mut App| call(app, "audio.sounds", json!({}))[0]["state"].as_str().unwrap_or("").to_string();
    call(&mut app, "audio.load", json!({"sounds": ["game:/sfx/late.wav"]}));
    let t0 = std::time::Instant::now();
    while state(&mut app) != "failed" {
        assert!(t0.elapsed().as_secs() < 10, "{}", call(&mut app, "audio.sounds", json!({})));
        app.update(0.0);
    }
    let e = err(&mut app, "audio.play", json!({"sound": "game:/sfx/late.wav"}));
    assert_eq!(e.code, gv_core::codes::BAD_STATE);
    // the hint is the fix that follows
    assert!(e.data["hint"].as_str().unwrap().contains(r#"assets.reload {"path": "game:/sfx/late.wav"}"#), "{e}");
    std::fs::write(pkg.join("sfx/late.wav"), sine_wav(22_050, 440.0, 0.5)).unwrap();
    call(&mut app, "assets.reload", json!({"path": "game:/sfx/late.wav"}));
    let t0 = std::time::Instant::now();
    while state(&mut app) != "ready" {
        assert!(t0.elapsed().as_secs() < 10, "{}", call(&mut app, "audio.sounds", json!({})));
        app.update(0.0);
    }
    let v = call(&mut app, "audio.play", json!({"sound": "game:/sfx/late.wav"}));
    assert!((v["duration_s"].as_f64().unwrap() - 0.5).abs() < 0.01);
}

// ------------------------------------------------------------------------------ synth kinds

/// FNV-1a 64 over the f32 bits, continued from `h` (the hash `audio.render_offline` uses).
fn pcm_fnv(mut h: u64, samples: &[f32]) -> u64 {
    for x in samples {
        for b in x.to_bits().to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}
const FNV_START: u64 = 0xcbf2_9ce4_8422_2325;

fn synth(reference: &str) -> gv_audio::SoundData {
    gv_audio::synth::SynthSpec::parse(reference).unwrap_or_else(|e| panic!("{reference}: {e:?}")).render()
}

/// Per kind: the hash of its PCM at the defaults, and one hash over its PCM with every
/// parameter at its minimum and at its maximum in turn. Same values natively and in wasm.
/// The first six rows were taken before thud, clink, shatter and snap existed: those kinds
/// render what they always did.
const GOLDEN_SYNTH_HASHES: [(&str, &str, &str); 10] = [
    ("click", "acc3d6deea39c47f", "ed22c58887f0b962"),
    ("clank", "43abf531fe5320c8", "8847d6737fb47bc8"),
    ("ratchet", "65e1f2427920f493", "47c14bfa21013bdf"),
    ("motor", "c139013631122a25", "416f7c2e7913592e"),
    ("tone", "a31b70d0af281a5f", "af721b0b19e7b804"),
    ("noise", "b85ea88f93ef6a4d", "10988aa1371ab114"),
    ("thud", "c1b1c404ac443b0d", "433a7d82de9865c6"),
    ("clink", "09535602f1e96064", "6756dc522d49f68a"),
    ("shatter", "aa546edf8644573f", "0cee2a3ba6962012"),
    ("snap", "5f23ddd6cf1c5c27", "e0f6519246498420"),
];

/// The same for the kinds that came after those ten: the loops of things that stay on.
const GOLDEN_LOOP_SYNTH_HASHES: [(&str, &str, &str); 2] =
    [("arc", "8709ff121ad332c0", "01dbe697673ee1f2"), ("hum", "aed451eb346652f6", "bffe86c00de38ae6")];

#[test]
fn synth_kinds_match_golden() {
    let kinds = serde_json::to_value(gv_audio::synth::describe()).unwrap();
    let mut got = Vec::new();
    for k in kinds.as_array().unwrap() {
        let kind = k["kind"].as_str().unwrap();
        let at_defaults = pcm_fnv(FNV_START, &synth(&format!("synth:{kind}")).samples);
        let mut sweep = FNV_START;
        for p in k["params"].as_array().unwrap() {
            for end in ["min", "max"] {
                sweep = pcm_fnv(sweep, &synth(&format!("synth:{kind}?{}={}", p["name"].as_str().unwrap(), p[end])).samples);
            }
        }
        got.push((kind.to_string(), gv_core::snapshot::hash_hex(at_defaults), gv_core::snapshot::hash_hex(sweep)));
    }
    for (k, d, s) in &got {
        eprintln!("    (\"{k}\", \"{d}\", \"{s}\"),");
    }
    let got: Vec<(&str, &str, &str)> = got.iter().map(|(k, d, s)| (k.as_str(), d.as_str(), s.as_str())).collect();
    let golden: Vec<(&str, &str, &str)> = GOLDEN_SYNTH_HASHES.iter().chain(&GOLDEN_LOOP_SYNTH_HASHES).copied().collect();
    assert_eq!(got, golden, "a synth kind renders other samples than the golden ones (native vs wasm drift?)");
}

/// Power spectrum of `x` (bins 0..=n/2 of a radix-2 FFT of the zero-padded signal) and the
/// width of a bin in Hz. The twiddles come from `dmath`, so the numbers are the same natively
/// and in wasm.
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
    ((0..=n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), gv_audio::synth::SYNTH_RATE as f64 / n as f64)
}

/// Spectral centroid in Hz (the mean frequency weighted by power) and the spread around it.
fn centroid_and_width(x: &[f32]) -> (f64, f64) {
    let (p, hz) = power_spectrum(x);
    let total: f64 = p.iter().sum::<f64>().max(1e-30);
    let c = p.iter().enumerate().map(|(k, v)| k as f64 * hz * v).sum::<f64>() / total;
    let var = p.iter().enumerate().map(|(k, v)| (k as f64 * hz - c) * (k as f64 * hz - c) * v).sum::<f64>() / total;
    (c, var.sqrt())
}

fn centroid(x: &[f32]) -> f64 {
    centroid_and_width(x).0
}

/// Sign changes per second, halved: the frequency a pure tone would have.
fn zero_crossing_hz(x: &[f32]) -> f64 {
    let crossings = x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    crossings as f64 * 0.5 * gv_audio::synth::SYNTH_RATE as f64 / x.len().max(1) as f64
}

fn peak_of(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms_of(x: &[f32]) -> f64 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn energy_of(x: &[f32]) -> f64 {
    x.iter().map(|&v| v as f64 * v as f64).sum()
}

/// Seconds until the sound has fallen below 1 % of its peak for good (-40 dB).
fn audible_s(x: &[f32]) -> f64 {
    let floor = peak_of(x) * 0.01;
    x.iter().rposition(|v| v.abs() > floor).unwrap_or(0) as f64 / gv_audio::synth::SYNTH_RATE as f64
}

/// Frames in `ms` milliseconds of a synthesized sound.
fn ms(ms: f64) -> usize {
    (ms * 1e-3 * gv_audio::synth::SYNTH_RATE as f64) as usize
}

/// The kinds are different to an ear. Nobody who works on this has one, so it is said in
/// numbers: where the power sits in the spectrum, and how long the sound lasts.
#[test]
fn impact_kinds_differ_by_spectrum_and_length() {
    let s = |r: &str| synth(r).samples;
    let (thud, clank, clink, shatter, snap) = (s("synth:thud"), s("synth:clank"), s("synth:clink"), s("synth:shatter"), s("synth:snap"));
    for (name, x) in [("thud", &thud), ("clank", &clank), ("clink", &clink), ("shatter", &shatter), ("snap", &snap)] {
        eprintln!(
            "{name:8} {:.3} s, audible {:.3} s, peak {:.3}, rms {:.4}, centroid {:.0} Hz, zero crossings {:.0} Hz",
            x.len() as f64 / 48_000.0,
            audible_s(x),
            peak_of(x),
            rms_of(x),
            centroid(x),
            zero_crossing_hz(x)
        );
    }
    // dull < metal < glass, each at least twice the one before, by both measures
    let (a, b, c) = (centroid(&thud), centroid(&clank), centroid(&clink));
    assert!(a * 2.0 < b && b * 2.0 < c, "centroids: thud {a}, clank {b}, clink {c}");
    assert!((150.0..300.0).contains(&a) && (500.0..900.0).contains(&b) && (3000.0..6000.0).contains(&c), "{a} {b} {c}");
    let (a, b, c) = (zero_crossing_hz(&thud), zero_crossing_hz(&clank), zero_crossing_hz(&clink));
    assert!(a * 2.0 < b && b * 2.0 < c, "zero crossings: thud {a}, clank {b}, clink {c}");
    // something that breaks goes on several times longer than one clink
    let (one, many) = (audible_s(&clink), audible_s(&shatter));
    assert!(many > 3.0 * one && shatter.len() > 3 * clink.len(), "clink {one} s, shatter {many} s");

    // thud: the pitch falls to `freq` (180 Hz), from higher the more `drop` there is
    let late = zero_crossing_hz(&thud[ms(100.0)..ms(300.0)]);
    assert!((170.0..190.0).contains(&late), "{late}");
    let start = |r: &str| zero_crossing_hz(&s(r)[..ms(20.0)]);
    let (flat, default, steep) = (start("synth:thud?drop=0&noise=0"), start("synth:thud?noise=0"), start("synth:thud?drop=2&noise=0"));
    eprintln!("thud: first 20 ms at {flat:.0} / {default:.0} / {steep:.0} Hz for drop 0 / 0.5 / 2, then {late:.0} Hz");
    assert!(flat < default && default < steep && steep > 1.5 * flat, "{flat} {default} {steep}");
    // ... and `brightness` opens the contact noise up
    let contact = |b: f32| centroid(&s(&format!("synth:thud?noise=1&brightness={b}"))[..ms(20.0)]);
    let (dull, mid, bright) = (contact(0.0), contact(0.4), contact(1.0));
    eprintln!("thud: contact noise centred at {dull:.0} / {mid:.0} / {bright:.0} Hz for brightness 0 / 0.4 / 1");
    assert!(dull * 2.0 < mid && mid * 2.0 < bright, "{dull} {mid} {bright}");

    // snap: a crack of white noise in the first millisecond, then a low body; a thud has no crack
    let (crack, body) = (centroid(&snap[..ms(1.0)]), centroid(&snap[ms(5.0)..ms(50.0)]));
    let thud_start = centroid(&thud[..ms(1.0)]);
    eprintln!("snap: first ms centred at {crack:.0} Hz, 5..50 ms at {body:.0} Hz; thud's first ms at {thud_start:.0} Hz");
    assert!(crack > 5000.0 && (200.0..300.0).contains(&body) && crack > 10.0 * thud_start, "{crack} {body} {thud_start}");
    // without the crack it is a low thump, with nothing but the crack the body is half as loud
    let no_crack = s("synth:snap?crack=0");
    assert!(centroid(&no_crack[..ms(1.0)]) < 1000.0, "{}", centroid(&no_crack[..ms(1.0)]));
    let ratio = rms_of(&s("synth:snap?crack=1")[ms(5.0)..ms(50.0)]) / rms_of(&no_crack[ms(5.0)..ms(50.0)]);
    assert!((ratio - 0.5).abs() < 0.02, "{ratio}");

    // shatter: a crack, then pieces that thin out over `dur` (0.6 s) and are gone soon after it
    let (first, second, after) =
        (energy_of(&shatter[ms(30.0)..ms(300.0)]), energy_of(&shatter[ms(300.0)..ms(600.0)]), energy_of(&shatter[ms(600.0)..]));
    eprintln!(
        "shatter: energy {:.1} in the crack, {first:.1} / {second:.1} in the halves of dur, {after:.2} after it",
        energy_of(&shatter[..ms(30.0)])
    );
    assert!(energy_of(&shatter[..ms(30.0)]) > 10.0 && first > 2.0 * second && second > 10.0 * after, "{first} {second} {after}");
    assert!(centroid(&shatter[..ms(1.0)]) > 5000.0, "the crack is noise");
    // more pieces carry more energy after the crack, and `spread` widens their band
    let pieces = |n: u32| energy_of(&s(&format!("synth:shatter?pieces={n}"))[ms(30.0)..]);
    assert!(pieces(1) * 3.0 < pieces(14), "{} {}", pieces(1), pieces(14));
    let width = |sp: f32| centroid_and_width(&s(&format!("synth:shatter?spread={sp}"))[ms(30.0)..]).1;
    let (narrow, default, wide) = (width(0.0), width(0.7), width(2.0));
    eprintln!("shatter: the pieces' band is {narrow:.0} / {default:.0} / {wide:.0} Hz wide for spread 0 / 0.7 / 2");
    assert!(narrow < default && default < wide, "{narrow} {default} {wide}");

    // clink: `freq` moves it, `spread` pulls its partials apart, `decay` is how long it rings
    assert!(centroid(&s("synth:clink?freq=1000")) * 2.0 < centroid(&clink));
    assert!(centroid(&s("synth:clink?spread=0.2")) < centroid(&clink) && centroid(&clink) < centroid(&s("synth:clink?spread=2")));
    let ring = audible_s(&s("synth:clink?decay=0.2"));
    assert!(ring > 4.0 * one && ring < 6.0 * one, "{ring} against {one}");
}

#[test]
fn new_synth_kinds_play_through_the_api() {
    let mut app = app();
    let synths = call(&mut app, "audio.synths", json!({}));
    let synths = synths.as_array().unwrap();
    assert_eq!(synths.len(), 12);
    for kind in ["thud", "clink", "shatter", "snap"] {
        let k = synths.iter().find(|k| k["kind"] == kind).unwrap_or_else(|| panic!("audio.synths has no {kind}"));
        assert!(k["doc"].as_str().unwrap().len() > 20, "{k}");
        for p in k["params"].as_array().unwrap() {
            let (lo, hi, d) = (p["min"].as_f64().unwrap(), p["max"].as_f64().unwrap(), p["default"].as_f64().unwrap());
            assert!(lo < hi && (lo..=hi).contains(&d) && !p["doc"].as_str().unwrap().is_empty(), "{kind}: {p}");
        }
        for name in ["gain", "seed"] {
            assert!(k["params"].as_array().unwrap().iter().any(|p| p["name"] == name), "{kind} has no {name}");
        }
    }
    // rendered once, cached under the canonical key, and it ends by itself
    for (kind, key, secs) in [
        ("thud", "synth:thud?brightness=0.4&decay=0.08&drop=0.5&freq=180&gain=0.8&noise=0.3&seed=1", 0.65),
        ("clink", "synth:clink?decay=0.04&freq=2600&gain=0.7&seed=1&spread=1", 0.325),
        ("shatter", "synth:shatter?decay=0.05&dur=0.6&freq=2600&gain=0.8&pieces=14&seed=1&spread=0.7", 1.01),
        ("snap", "synth:snap?crack=0.7&decay=0.06&freq=220&gain=0.8&seed=1", 0.488),
    ] {
        let r = call(&mut app, "audio.play", json!({"sound": format!("synth:{kind}")}));
        assert_eq!((r["sound"].as_str(), r["state"].as_str(), r["loop"].as_bool()), (Some(key), Some("playing"), Some(false)), "{r}");
        assert!((r["duration_s"].as_f64().unwrap() - secs).abs() < 1e-3, "{r}");
        let again =
            call(&mut app, "audio.play", json!({"sound": format!("synth:{kind}?gain={}", if kind == "clink" { 0.7 } else { 0.8 })}));
        assert_eq!(again["sound"], key);
        let out = call(&mut app, "audio.render_offline", json!({"seconds": secs + 0.05}));
        eprintln!("{kind} twice through the mixer: peak {} rms {} hash {}", out["peak"], out["rms"], out["hash"]);
        assert_eq!((out["voices_before"].as_u64(), out["voices_after"].as_u64()), (Some(2), Some(0)), "{out}");
        assert!(
            out["peak"].as_f64().unwrap() > 0.5 && out["peak"].as_f64().unwrap() <= 1.0 && out["rms"].as_f64().unwrap() > 0.05,
            "{out}"
        );
    }
    assert_eq!(status(&mut app)["sounds"]["ready"], 4, "one bank entry per kind");
    // a parameter outside its range, or one the kind does not have, is refused with the range
    for (bad, says) in [
        ("synth:thud?freq=1", "freq"),
        ("synth:thud?drop=3", "drop"),
        ("synth:clink?decay=1", "decay"),
        ("synth:clink?brightness=1", "spread ("),
        ("synth:shatter?pieces=0", "pieces"),
        ("synth:shatter?dur=5", "dur"),
        ("synth:snap?crack=2", "crack"),
        ("synth:snap?seed=-1", "seed"),
    ] {
        let e = err(&mut app, "audio.play", json!({"sound": bad}));
        assert!(e.data["hint"].as_str().unwrap().contains(says), "{bad}: {e}");
    }
}

// --------------------------------------------------------------------------- play at a point

/// An app with one `audio.Listener` (range 30, inner 3, pan_width 10) at `at`.
fn ears_app(at: [f32; 2]) -> App {
    let mut app = app();
    let l = app.world.spawn_named("ears");
    app.world.insert(l, Listener::default());
    app.world.insert(l, Transform2D { pos: at, rot: 0.0 });
    app
}

/// Renders `seconds` in stereo: (rms left, rms right, the reply of audio.render_offline).
fn render_lr(app: &mut App, seconds: f64) -> (f64, f64, Value) {
    let r = call(app, "audio.render_offline", json!({"seconds": seconds, "wav": true}));
    use base64::Engine as _;
    let d = sound::decode(&base64::engine::general_purpose::STANDARD.decode(r["wav_base64"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(d.channels, 2);
    let side = |c: usize| d.samples.iter().skip(c).step_by(2).copied().collect::<Vec<f32>>();
    (rms_of(&side(0)), rms_of(&side(1)), r)
}

/// Gain of the default listener at 5 m: ((range - d) / (range - inner))².
fn gain_at_5m() -> f32 {
    let t = 25.0f32 / 27.0;
    t * t
}

const TONE: &str = "synth:tone?freq=440&dur=0.2&gain=0.5";

#[test]
fn positioned_plays_are_heard_from_their_place() {
    // the listener is not at the origin: what counts is the offset from it
    let mut app = ears_app([2.0, 1.0]);
    let g5 = gain_at_5m() as f64;
    // 5 m to the left: half way to full left, quieter by the distance
    let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": [-3.0, 1.0]}));
    assert_eq!(r["state"], "playing");
    assert!((r["pan"].as_f64().unwrap() + 0.5).abs() < 1e-6 && (r["gain"].as_f64().unwrap() - g5).abs() < 1e-6, "{r}");
    let v = call(&mut app, "audio.voices", json!({}));
    let voice = &v["voices"][0];
    assert_eq!((&voice["voice"], &voice["pos"]), (&r["voice"], &json!([-3.0, 1.0])), "{v}");
    assert!((voice["volume"].as_f64().unwrap() - g5).abs() < 1e-6 && (voice["pan"].as_f64().unwrap() + 0.5).abs() < 1e-6, "{v}");
    let (l, rr, out) = render_lr(&mut app, 0.25);
    eprintln!("5 m left: rms L {l:.4} R {rr:.4}, peak {}", out["peak"]);
    // the balance law keeps the near side at full level and gives the far side (1 - |pan|)
    assert!(l > 0.1 && (l / rr - 2.0).abs() < 0.02, "left {l} right {rr}");
    assert!((out["peak"].as_f64().unwrap() - 0.5 * g5).abs() < 2e-3, "{out}");
    // 5 m to the right: the mirror image
    let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": [7.0, 1.0]}));
    assert!((r["pan"].as_f64().unwrap() - 0.5).abs() < 1e-6 && (r["gain"].as_f64().unwrap() - g5).abs() < 1e-6, "{r}");
    let (l2, r2, _) = render_lr(&mut app, 0.25);
    eprintln!("5 m right: rms L {l2:.4} R {r2:.4}");
    assert!((r2 / l2 - 2.0).abs() < 0.02 && (r2 - l).abs() < 1e-3 && (l2 - rr).abs() < 1e-3, "left {l2} right {r2}");
    // above and below pan nothing
    let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": [2.0, 11.0]}));
    assert_eq!(r["pan"], 0.0);
    let (l3, r3, _) = render_lr(&mut app, 0.25);
    assert!(l3 > 0.05 && l3 == r3, "left {l3} right {r3}");

    // at or beyond the range nothing is started: no voice, and it is counted
    let before = status(&mut app);
    for pos in [[40.0, 1.0], [32.0, 1.0], [2.0, -29.0], [1.0e6, -1.0e6]] {
        let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": pos}));
        assert_eq!((&r["state"], &r["voice"], &r["gain"]), (&json!("inaudible"), &Value::Null, &json!(0.0)), "{pos:?}: {r}");
        assert_eq!(r["sound"], "synth:tone?dur=0.2&freq=440&gain=0.5&wave=0", "the sound is still checked and named");
    }
    let after = status(&mut app);
    assert_eq!(after["stats"]["inaudible"], 4, "{after}");
    assert_eq!((&after["voices"], &after["stats"]["played"]), (&json!(0), &before["stats"]["played"]), "{after}");
    assert_eq!(call(&mut app, "audio.render_offline", json!({"seconds": 0.05}))["peak"], 0.0);
    // a looping sound out of range is not started either; a wrong sound is still an error there
    let r = call(&mut app, "audio.play", json!({"sound": "synth:motor", "pos": [99.0, 0.0]}));
    assert_eq!((&r["state"], &r["loop"]), (&json!("inaudible"), &json!(true)), "{r}");
    err(&mut app, "audio.play", json!({"sound": "synth:clonk", "pos": [99.0, 0.0]}));
    // just inside the range it plays, very quietly
    let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": [31.9, 1.0]}));
    assert!(r["state"] == "playing" && r["gain"].as_f64().unwrap() > 0.0 && r["gain"].as_f64().unwrap() < 1e-4, "{r}");
}

#[test]
fn a_positioned_play_is_the_unplaced_play_at_the_gain_and_pan_it_reports() {
    let hash = |listener: bool, params: Value| {
        let mut app = if listener { ears_app([0.0, 0.0]) } else { app() };
        let r = call(&mut app, "audio.play", params);
        assert_eq!(r["state"], "playing", "{r}");
        let out = call(&mut app, "audio.render_offline", json!({"seconds": 0.25}));
        (out["hash"].as_str().unwrap().to_string(), out["peak"].as_f64().unwrap(), r)
    };
    let g5 = gain_at_5m();
    // within `inner` (3 m): the stated volume, bit for bit
    let (full, _, r) = hash(true, json!({"sound": TONE, "volume": 0.8, "pos": [0.0, 2.5]}));
    assert_eq!((&r["gain"], &r["pan"]), (&json!(1.0), &json!(0.0)), "{r}");
    assert_eq!(full, hash(true, json!({"sound": TONE, "volume": 0.8})).0);
    assert_eq!(full, hash(true, json!({"sound": TONE, "volume": 0.8, "pos": [0.0, -3.0]})).0, "`inner` itself is still full volume");
    // at 5 m: the stated volume times the gain, at the pan of the offset
    let (placed, peak_half, r) = hash(true, json!({"sound": TONE, "volume": 0.5, "pos": [-3.0, 4.0]}));
    assert!((r["gain"].as_f64().unwrap() as f32 - g5).abs() < 1e-7 && (r["pan"].as_f64().unwrap() + 0.3).abs() < 1e-6, "{r}");
    assert_eq!(placed, hash(true, json!({"sound": TONE, "volume": 0.5 * g5, "pan": -0.3f32})).0);
    assert_ne!(placed, full);
    // twice the stated volume is twice the level
    let (_, peak_full, _) = hash(true, json!({"sound": TONE, "volume": 1.0, "pos": [-3.0, 4.0]}));
    eprintln!("5 m away at volume 0.5 / 1: peak {peak_half} / {peak_full} (gain {g5})");
    assert!((peak_full / peak_half - 2.0).abs() < 1e-3 && (peak_full - 0.5 * g5 as f64).abs() < 2e-3, "{peak_half} {peak_full}");
    // no listener: centred at the stated volume wherever it is, as a spatial emitter is
    let (alone, _, r) = hash(false, json!({"sound": TONE, "volume": 0.8, "pos": [500.0, -80.0]}));
    assert_eq!((&r["gain"], &r["pan"]), (&json!(1.0), &json!(0.0)), "{r}");
    assert_eq!(alone, full);
    // an unplaced play says nothing about gain or pan, as before
    let (_, _, r) = hash(true, json!({"sound": TONE}));
    assert!(r.get("gain").is_none() && r.get("pan").is_none() && r["voice"].is_u64(), "{r}");
}

#[test]
fn the_first_listener_with_a_transform_hears() {
    let mut app = app();
    // a listener that is nowhere does not hear: as if there were none
    let nowhere = app.world.spawn_named("nowhere");
    app.world.insert(nowhere, Listener { range: 1.0, inner: 0.5, pan_width: 1.0 });
    let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": [50.0, 0.0]}));
    assert_eq!((&r["state"], &r["gain"], &r["pan"]), (&json!("playing"), &json!(1.0), &json!(0.0)), "{r}");
    // the first one that is somewhere does, with its own range and width
    let near = app.world.spawn_named("near");
    app.world.insert(near, Listener { range: 100.0, inner: 60.0, pan_width: 100.0 });
    app.world.insert(near, Transform2D { pos: [10.0, 0.0], rot: 0.0 });
    let far = app.world.spawn_named("far");
    app.world.insert(far, Listener::default());
    app.world.insert(far, Transform2D { pos: [50.0, 0.0], rot: 0.0 });
    let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": [50.0, 0.0]}));
    assert!(r["gain"] == 1.0 && (r["pan"].as_f64().unwrap() - 0.4).abs() < 1e-6, "{r}");
    assert_eq!(gv_audio::ears(&app.world).map(|e| e.at), Some([10.0, 0.0]));
    // a listener that is not a number hears nothing, and nothing is stored or panics
    app.world.insert(near, Transform2D { pos: [f32::NAN, 0.0], rot: 0.0 });
    let r = call(&mut app, "audio.play", json!({"sound": TONE, "pos": [50.0, 0.0]}));
    assert_eq!((&r["state"], &r["gain"], &r["pan"]), (&json!("inaudible"), &json!(0.0), &json!(0.0)), "{r}");
    assert_eq!(gv_audio::play_at(&mut app, TONE, [50.0, 0.0], 1.0, 1.0, gv_audio::Bus::Sfx), gv_audio::PointPlay::Inaudible);
}

#[test]
fn hostile_positions_are_refused_with_a_hint() {
    let mut app = ears_app([0.0, 0.0]);
    // not finite (1e39 does not fit an f32), or further out than a world is
    for pos in [json!([1e39, 0.0]), json!([0.0, -1e300]), json!([2.0e6, 0.0]), json!([0.0, -1.000001e6])] {
        let e = err(&mut app, "audio.play", json!({"sound": TONE, "pos": pos}));
        assert!(e.message.contains("not a world position") && e.data["hint"].as_str().unwrap().contains("1000000"), "{pos}: {e}");
    }
    // not two numbers
    for pos in [json!(["a", 1]), json!([1.0]), json!([1, 2, 3]), json!("here"), json!({"x": 1, "y": 2}), json!([null, 0]), json!(7)] {
        let e = err(&mut app, "audio.play", json!({"sound": TONE, "pos": pos}));
        assert_eq!(e.data["field"], "pos", "{pos}: {e}");
    }
    // a place and a balance at once: which one is meant?
    let e = err(&mut app, "audio.play", json!({"sound": TONE, "pos": [1.0, 0.0], "pan": 0.0}));
    assert!(e.message.contains("pos and pan") && e.data["hint"].as_str().unwrap().contains("pick one"), "{e}");
    err(&mut app, "audio.play", json!({"sound": TONE, "pan": 1.5}));
    // nothing of that started anything
    assert_eq!(status(&mut app)["voices"], 0);
    // a null is an absent field; the edge of the allowed range is a position (and out of earshot)
    assert_eq!(call(&mut app, "audio.play", json!({"sound": TONE, "pos": null, "pan": null}))["state"], "playing");
    assert_eq!(call(&mut app, "audio.play", json!({"sound": TONE, "pos": [-1.0e6, 1.0e6]}))["state"], "inaudible");
}

fn stats(app: &mut App) -> (u64, u64, u64, u64) {
    let s = status(app);
    let n = |k: &str| s["stats"][k].as_u64().unwrap_or_else(|| panic!("no stats.{k} in {s}"));
    (n("point_plays"), n("point_dropped"), n("inaudible"), n("played"))
}

fn warnings_about(app: &mut App, what: &str) -> usize {
    status(app)["warnings"].as_array().unwrap().iter().filter(|w| w.as_str().unwrap().contains(what)).count()
}

#[test]
fn play_at_follows_the_rules_of_emitter_plays() {
    use gv_audio::{Bus, PointPlay, play_at};
    let mut app = ears_app([0.0, 0.0]);
    app.world.runtime_mut::<Assets>().unwrap().insert_bytes("test:/bad.wav", b"RIFF....WAVEjunk".to_vec()).unwrap();
    // heard from its place, at the stated volume times the gain of the distance
    let PointPlay::Playing(id) = play_at(&mut app, "synth:thud", [-3.0, 4.0], 0.5, 1.2, Bus::Ui) else { panic!("not started") };
    let v = call(&mut app, "audio.voices", json!({}));
    let voice = &v["voices"][0];
    assert_eq!(
        (&voice["voice"], &voice["pos"], &voice["bus"], &voice["loop"], &voice["entity"]),
        (&json!(id), &json!([-3.0, 4.0]), &json!("ui"), &json!(false), &Value::Null),
        "{v}"
    );
    assert!(
        (voice["volume"].as_f64().unwrap() - 0.5 * gain_at_5m() as f64).abs() < 1e-6 && (voice["pan"].as_f64().unwrap() + 0.3).abs() < 1e-6,
        "{v}"
    );
    assert!((voice["pitch"].as_f64().unwrap() - 1.2).abs() < 1e-6, "{v}");
    assert_eq!(stats(&mut app), (1, 0, 0, 1));
    // numbers out of range are brought into it, never refused into the caller
    assert!(matches!(play_at(&mut app, "synth:clink", [1.0, 0.0], 9.0, 100.0, Bus::Sfx), PointPlay::Playing(_)));
    let v = call(&mut app, "audio.voices", json!({}));
    assert_eq!((&v["voices"][1]["volume"], &v["voices"][1]["pitch"]), (&json!(4.0), &json!(8.0)), "{v}");
    // nothing to hear: nothing started, no voice spent, counted
    assert_eq!(play_at(&mut app, "synth:thud", [30.0, 0.0], 1.0, 1.0, Bus::Sfx), PointPlay::Inaudible);
    assert_eq!(play_at(&mut app, "synth:thud", [0.0, 300.0], 1.0, 1.0, Bus::Sfx), PointPlay::Inaudible);
    assert_eq!(play_at(&mut app, "synth:thud", [1.0, 0.0], 0.0, 1.0, Bus::Sfx), PointPlay::Inaudible);
    assert_eq!(
        play_at(&mut app, "synth:nope", [99.0, 0.0], -1.0, 1.0, Bus::Sfx),
        PointPlay::Inaudible,
        "what is not heard is not looked up"
    );
    assert_eq!(stats(&mut app), (2, 0, 4, 2));
    // numbers that are not numbers: dropped, with one warning for all of them
    for (pos, volume, pitch) in
        [([f32::NAN, 0.0], 1.0, 1.0), ([0.0, f32::INFINITY], 1.0, 1.0), ([0.0, 0.0], f32::NAN, 1.0), ([0.0, 0.0], 1.0, f32::NEG_INFINITY)]
    {
        assert_eq!(play_at(&mut app, "synth:thud", pos, volume, pitch, Bus::Sfx), PointPlay::Dropped);
    }
    assert_eq!((stats(&mut app), warnings_about(&mut app, "not a finite number")), ((2, 4, 4, 2), 1));
    // a sound that does not exist or failed: dropped, one warning per sound however often
    for _ in 0..10 {
        for sound in ["synth:nope", "game:missing", "test:/bad.wav", "synth:thud?freq=1", ""] {
            assert_eq!(play_at(&mut app, sound, [1.0, 0.0], 1.0, 1.0, Bus::Sfx), PointPlay::Dropped, "{sound}");
        }
    }
    assert_eq!(stats(&mut app), (2, 54, 4, 2));
    for what in ["'nope'", "game:missing", "test:/bad.wav", "freq=1", "empty sound"] {
        assert_eq!(warnings_about(&mut app, what), 1, "{what}: {}", status(&mut app)["warnings"]);
    }
    assert_eq!(status(&mut app)["warnings"].as_array().unwrap().len(), 6, "{}", status(&mut app)["warnings"]);
    // a suspended output (the web before a click) skips and counts, as it does for emitters
    gv_audio::set_suspended(&mut app, true);
    for _ in 0..5 {
        assert_eq!(play_at(&mut app, "synth:thud", [1.0, 0.0], 1.0, 1.0, Bus::Sfx), PointPlay::Dropped);
    }
    assert_eq!(stats(&mut app), (2, 59, 4, 2));
    gv_audio::set_suspended(&mut app, false);
    assert!(matches!(play_at(&mut app, "synth:snap", [1.0, 0.0], 1.0, 1.0, Bus::Sfx), PointPlay::Playing(_)));
    // every call is in exactly one counter, and only three voices were ever spent
    let (plays, dropped, inaudible, played) = stats(&mut app);
    assert_eq!((plays + dropped + inaudible, played, plays), (2 + 4 + 4 + 50 + 5 + 1, 3, 3));
    assert_eq!(status(&mut app)["voices"], 3);
    // without the plugin there is nothing to play on, and nothing to panic about
    assert_eq!(play_at(&mut App::new(), "synth:thud", [0.0, 0.0], 1.0, 1.0, Bus::Sfx), PointPlay::Dropped);
}

/// A file that is not there: the first play waits and is dropped, later ones are dropped at
/// once, and the sound is reported once. When the file exists, it plays.
#[test]
fn play_at_with_a_missing_file_warns_once() {
    use gv_audio::{Bus, PointPlay, play_at};
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_audio").join(target).join("point");
    let _ = std::fs::remove_dir_all(&root);
    let pkg = root.join("game");
    std::fs::create_dir_all(pkg.join("sfx")).unwrap();
    std::fs::write(pkg.join("package.toml"), "[package]\nid = \"game\"\nversion = \"1.0.0\"\n").unwrap();
    let mut app = App::new();
    app.add_plugin(AssetsPlugin { roots: vec![root] });
    app.add_plugin(AudioPlugin::default());
    app.update(0.0);
    let first = play_at(&mut app, "game:/sfx/hit.wav", [0.0, 0.0], 1.0, 1.0, Bus::Sfx);
    assert!(matches!(first, PointPlay::Pending(_) | PointPlay::Dropped), "{first:?}");
    let state = |app: &mut App| call(app, "audio.sounds", json!({}))[0]["state"].as_str().unwrap_or("").to_string();
    let t0 = std::time::Instant::now();
    while state(&mut app) != "failed" || status(&mut app)["pending"] != 0 {
        assert!(t0.elapsed().as_secs() < 10, "{}", status(&mut app));
        app.update(0.0);
    }
    assert_eq!(stats(&mut app), (0, 1, 0, 0));
    for _ in 0..20 {
        assert_eq!(play_at(&mut app, "game:/sfx/hit.wav", [0.0, 0.0], 1.0, 1.0, Bus::Sfx), PointPlay::Dropped);
        app.update(0.0);
    }
    assert_eq!(stats(&mut app), (0, 21, 0, 0));
    assert_eq!(warnings_about(&mut app, "hit.wav"), 1, "{}", status(&mut app)["warnings"]);
    assert_eq!(status(&mut app)["warnings"].as_array().unwrap().len(), 1);
    std::fs::write(pkg.join("sfx/hit.wav"), sine_wav(22_050, 440.0, 0.5)).unwrap();
    call(&mut app, "assets.reload", json!({"path": "game:/sfx/hit.wav"}));
    let t0 = std::time::Instant::now();
    while state(&mut app) != "ready" {
        assert!(t0.elapsed().as_secs() < 10, "{}", call(&mut app, "audio.sounds", json!({})));
        app.update(0.0);
    }
    assert!(matches!(play_at(&mut app, "game:/sfx/hit.wav", [0.0, 0.0], 1.0, 1.0, Bus::Sfx), PointPlay::Playing(_)));
    assert_eq!(stats(&mut app), (1, 21, 0, 1));
}

/// A burst of point plays between two frames (stealing voices) never loses a voice-end event.
#[test]
fn bursts_of_point_plays_never_lose_voice_ends() {
    let mut app = ears_app([0.0, 0.0]);
    for i in 0..3000 {
        // all within earshot, all around the listener
        let pos = [((i % 41) as f32 - 20.0) * 0.5, (i % 7) as f32 - 3.0];
        let p = gv_audio::play_at(&mut app, "synth:click", pos, 0.5, 1.0, gv_audio::Bus::Sfx);
        assert!(matches!(p, gv_audio::PointPlay::Playing(_)), "play {i}: {p:?}");
    }
    call(&mut app, "audio.render_offline", json!({"seconds": 2.0}));
    app.update(0.0);
    assert_eq!(call(&mut app, "audio.voices", json!({}))["count"], 0);
    let s = status(&mut app);
    let st = &s["stats"];
    let ended: u64 = ["finished", "stopped", "stolen", "rejected"].iter().map(|k| st[*k].as_u64().unwrap()).sum();
    assert_eq!((st["played"].as_u64(), ended), (Some(3000), 3000), "{s}");
    assert_eq!((st["point_plays"].as_u64(), st["point_dropped"].as_u64(), st["inaudible"].as_u64()), (Some(3000), Some(0), Some(0)), "{s}");
    assert_eq!((st["stolen"].as_u64(), st["finished"].as_u64()), (Some(3000 - 64), Some(64)), "{s}");
    assert_eq!(s["mixer"]["events_dropped"], 0);
    assert_eq!(st["queue_full"], 0);
}

#[test]
fn point_plays_and_the_new_synths_never_change_simulation_state() {
    let (mut a, _) = signal_app(true);
    let (mut b, _) = signal_app(true);
    // only `b` plays at points: from inside its ticks, as a game system does, and from the API
    b.add_system(Stage::Tick, "test.points", 10, |app| {
        let t = app.world.tick as f32;
        for (i, sound) in ["synth:thud", "synth:clink", "synth:shatter", "synth:snap", "synth:nope", "synth:thud?seed=2"].iter().enumerate()
        {
            gv_audio::play_at(app, sound, [t - 15.0 + i as f32, 2.0], 0.7, 1.0 + 0.01 * t, gv_audio::Bus::Sfx);
        }
        gv_audio::play_at(app, "synth:snap", [500.0, 0.0], 1.0, 1.0, gv_audio::Bus::Sfx);
    });
    for i in 0..30 {
        a.tick();
        b.tick();
        if i % 5 == 0 {
            call(&mut b, "audio.play", json!({"sound": "synth:shatter?pieces=5", "pos": [i as f64 - 10.0, 3.0]}));
            call(&mut b, "audio.play", json!({"sound": "synth:clink", "pos": [200.0, 0.0]}));
            call(&mut b, "audio.render_offline", json!({"seconds": 0.05}));
            b.run_stage(Stage::Frame);
        }
    }
    assert_eq!(a.state_hash_hex(), b.state_hash_hex());
    let snap = b.snapshot().unwrap();
    b.restore(&snap).unwrap();
    assert_eq!(a.state_hash_hex(), b.state_hash_hex());
    // and `b` did all of it: 6 sounds a tick of which one does not exist, one play out of earshot
    let s = status(&mut b);
    let st = &s["stats"];
    assert_eq!(
        (st["point_plays"].as_u64(), st["point_dropped"].as_u64(), st["inaudible"].as_u64()),
        (Some(150), Some(30), Some(36)),
        "{s}"
    );
    assert_eq!(status(&mut a)["stats"]["played"], 2, "`a` only has its emitter");
}

/// Offline render of positioned plays of the four new kinds around a listener. Same value
/// natively and in wasm: the gain and pan of a place, and the kinds, are the same numbers.
const GOLDEN_POINT_RENDER_HASH: &str = "b439363504ed78b4/b0d0fd865c47bc7b";

fn point_scene() -> Value {
    let mut app = ears_app([1.0, 0.5]);
    let mut replies = Vec::new();
    for (sound, pos, volume) in [
        ("synth:thud", [-4.0, 2.0], 1.0),
        ("synth:clink", [6.5, -1.0], 0.9),
        ("synth:shatter", [12.0, 3.0], 1.0),
        ("synth:snap?freq=300", [-9.0, 0.5], 0.8),
        ("synth:clank", [1.0, 25.0], 1.0),
    ] {
        let r = call(&mut app, "audio.play", json!({"sound": sound, "pos": pos, "volume": volume}));
        replies.push(json!([r["gain"], r["pan"]]));
    }
    gv_audio::play_at(&mut app, "synth:thud?freq=90&brightness=0", [3.0, -2.0], 0.6, 0.9, gv_audio::Bus::Sfx);
    let out = call(&mut app, "audio.render_offline", json!({"seconds": 0.5}));
    json!({"heard": replies, "render": out})
}

#[test]
fn point_render_is_deterministic_and_matches_golden() {
    let a = point_scene();
    assert_eq!(a, point_scene(), "two identical runs rendered different audio");
    assert_eq!(a["render"]["voices_before"], 6);
    let (peak, rms) = (a["render"]["peak"].as_f64().unwrap(), a["render"]["rms"].as_f64().unwrap());
    assert!(peak > 0.3 && peak <= 1.0 && rms > 0.02, "{a}");
    let heard = gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(a["heard"].to_string().as_bytes()));
    let combined = format!("{}/{heard}", a["render"]["hash"].as_str().unwrap());
    eprintln!("golden point render hash: {combined} (peak {peak}, rms {rms}, heard {})", a["heard"]);
    assert_eq!(combined, GOLDEN_POINT_RENDER_HASH, "the point render differs from the golden value (native vs wasm drift?)");
}
