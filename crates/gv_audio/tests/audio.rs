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
