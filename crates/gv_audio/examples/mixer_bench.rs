//! Mixer / synth / decoder cost, for docs/systems/audio.md.
//!
//!   cargo run -p gv_audio --release --example mixer_bench
//!
//! Renders 10 s of audio at 48 kHz stereo in 512-frame device buffers with N voices playing
//! (looping, resampled: pitch != 1, mixed mono + stereo sources, all four buses), and reports
//! the time per buffer and as a fraction of the real-time budget (512 / 48000 s = 10.7 ms).
use gv_audio::{
    Bus,
    mixer::{Cmd, VoiceParams, channel},
    sound,
    synth::SynthSpec,
};
use std::{sync::Arc, time::Instant};

const RATE: u32 = 48_000;
const BUF: usize = 512;
const SECONDS: usize = 10;

fn bench_voices(n: usize, sources: &[Arc<gv_audio::SoundData>]) -> (f64, f64) {
    let (mut ctl, mut mixer) = channel(RATE);
    for i in 0..n {
        let bus = [Bus::Sfx, Bus::Music, Bus::Ui, Bus::Sfx][i % 4];
        let params = VoiceParams {
            volume: 0.2,
            pan: (i as f32 / n.max(1) as f32) * 2.0 - 1.0,
            pitch: 0.75 + (i % 7) as f32 * 0.1,
            looping: true,
            bus,
        };
        let sound = sources[i % sources.len()].clone();
        if ctl.cmds.push(Cmd::Play { id: i as u32 + 1, sound, params }).is_err() {
            panic!("command ring full");
        }
    }
    let mut out = vec![0.0f32; BUF * 2];
    mixer.render(&mut out, 2); // apply commands, warm up
    assert_eq!(mixer.active_voices(), n);
    let blocks = SECONDS * RATE as usize / BUF;
    let t0 = Instant::now();
    for _ in 0..blocks {
        mixer.render(&mut out, 2);
    }
    let per_block_us = t0.elapsed().as_secs_f64() * 1e6 / blocks as f64;
    let budget_us = BUF as f64 / RATE as f64 * 1e6;
    (per_block_us, per_block_us / budget_us * 100.0)
}

fn main() {
    let sources: Vec<Arc<gv_audio::SoundData>> = ["motor?rpm=1800", "tone?freq=440&dur=1", "noise?dur=1&color=0.5"]
        .iter()
        .map(|s| Arc::new(SynthSpec::parse(s).unwrap().render()))
        .chain(std::iter::once(Arc::new(sound::decode(include_bytes!("../tests/data/test.ogg")).unwrap())))
        .collect();
    println!("mixer: {BUF}-frame stereo buffers at {RATE} Hz (budget {:.2} ms), looping resampled voices", BUF as f64 / RATE as f64 * 1e3);
    for n in [0, 1, 8, 16, 32, 64] {
        let (us, pct) = bench_voices(n, &sources);
        let per_voice = if n > 0 { format!("{:.0} ns/voice-frame", us * 1e3 / (n * BUF) as f64) } else { String::new() };
        println!("  {n:>2} voices: {us:>8.1} us/buffer  {pct:>5.2}% of real time  {per_voice}");
    }

    println!("synth (render once, cached by canonical key):");
    for s in
        ["click", "clank", "ratchet", "motor", "tone", "noise", "thud", "clink", "shatter", "snap", "shatter?pieces=64&dur=2&decay=0.2"]
    {
        let spec = SynthSpec::parse(s).unwrap();
        // the first render is what the first play of a sound costs (cold caches); the best of
        // 20 more is what the synthesis itself costs
        let t0 = Instant::now();
        let d = spec.render();
        let first = t0.elapsed().as_secs_f64() * 1e3;
        let mut best = f64::MAX;
        for _ in 0..20 {
            let t0 = Instant::now();
            std::hint::black_box(spec.render());
            best = best.min(t0.elapsed().as_secs_f64() * 1e3);
        }
        println!("  {:<44} {:>6.3} s audio in {first:>7.3} ms (best of 20: {best:.3} ms)", spec.canonical(), d.duration_s());
    }

    println!("decode:");
    let ogg = include_bytes!("../tests/data/test.ogg");
    let qoa = include_bytes!("../tests/data/test.qoa");
    let wav = sound::encode_wav16(1, RATE, &SynthSpec::parse("noise?dur=2").unwrap().render().samples);
    for (name, bytes) in [("ogg", &ogg[..]), ("qoa", &qoa[..]), ("wav16", &wav[..])] {
        let t0 = Instant::now();
        let d = sound::decode(bytes).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        println!("  {name:<6} {:>8} bytes -> {:.3} s, {} ch, {} Hz in {ms:.3} ms", bytes.len(), d.duration_s(), d.channels, d.rate);
    }
}
