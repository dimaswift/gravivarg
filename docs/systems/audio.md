# Audio (gv_audio)

## Purpose

gv_audio is the platform-agnostic sound layer:

- a real-time-safe **mixer** (64 voices, 4 buses, resampling, smoothing, limiter);
- **decoders** for WAV (hound), Ogg Vorbis (lewton) and QOA (qoaudio);
- **procedural mechanical sounds** (`synth:<kind>?k=v`);
- **emitters** that turn simulation `Signal`s into sounds;
- the agent-facing `audio.*` API, including deterministic offline rendering for tests.

Audio reacts to the simulation but **never feeds back into it**.

The crate does not open a device. gv_engine takes the mixer with `take_mixer` and hands it to
`gv_platform::audio::AudioDevice` (CoreAudio natively, WebAudio on the web). It then reports the
device with `set_output`. Without a device, the mixer stays in-process. It advances only through
`audio.render_offline` (bit-identical natively and in wasm) or through a *virtual* real-time
clock (`set_virtual_output`, the default in headless and nogpu).

```
main thread                                   audio thread (CoreAudio) / ScriptProcessor (web)
AudioRuntime ── Cmd (SPSC ring, 1024) ──────▶ MixerHandle::render(out, channels)
  sound bank (Arc<SoundData>)                    64 voice slots, 4 buses, limiter
  voice mirror  ◀── Event (SPSC ring, 1024) ──   ended voices (+ their Arc, dropped on main)
  Shared atomics (frames, peak, clipped, render ns) — stats only
```

The callback **never allocates or locks**:

- A voice's `Arc<SoundData>` comes in with `Cmd::Play` and goes back to the main thread inside
  the voice-end `Event`.
- If the event ring is full, the Arc waits in a pre-allocated 256-slot "grave".
- At most 512 commands are applied per render call.
- No voice end is ever lost. The main thread drains the event ring before it queues each
  command, so the events in flight never exceed the queued commands plus the live voices
  (1024 + 64). The ring plus the grave hold 1280. `audio.status` reports
  `mixer.events_dropped`, which stays 0.

## Components / resources

| Name | Kind | Fields (defaults) |
|---|---|---|
| `audio.Emitter` | component | `sounds: {signal name → sound}` (`"*"` matches any other signal), `volume` 1 (0..4), `pitch` 1 (0.05..8), `pitch_jitter` 0 (±0..0.5), `bus` sfx, `spatial` false, `volume_from` (JSON pointer into the signal's `data`, e.g. `"/impulse"`), `volume_scale` 1, `min_volume` 0.01 |
| `audio.Listener` | component | `range` 30 m (silent beyond), `inner` 3 m (full volume within), `pan_width` 10 m (offset that pans fully). The first listener with a `core.Transform2D` wins. |
| `AudioRuntime` | runtime resource (never serialized or hashed) | sound bank, voice mirror, mixer control side, output info, counters, warnings |

Both components are ordinary serialized simulation state, so they are part of snapshots and of
the state hash.

**Sounds** are named by a reference string:

- `synth:<kind>?k=v&...`: procedural, rendered once at 48 kHz and cached under its canonical key
  (parameters sorted, all values explicit).
- `<package>:/<path>.wav|.ogg|.qoa`: loaded through gv_assets (`Priority::Normal`, never
  gating the simulation) and decoded on the main thread.
- Keys registered by the game with `insert_sound(app, key, SoundData)`.

**The sound bank is bounded and follows its assets:**

- Some sounds are dropped after 600 frames without a play, load or emitter reference:
  synthesized sounds that no voice plays (they are rendered again on the next play), and
  failed sounds. Past 64 MiB of synthesized PCM, the least recently used idle synth sounds are
  dropped at the next frame. A sound a voice still plays is never dropped. A sound is dropped
  only on the main thread, after the voice-end events are drained. Asset-backed and
  `insert_sound` sounds are kept.
- Asset-backed sounds remember the asset generation they were decoded from. When the asset
  changes, the next frame or the next play/load decodes them again: a hot reload or
  `insert_bytes`, or a failed asset that is loading again after `assets.reload {path}`.
  Voices already playing keep the old data.
- `audio.load` also retries a sound that failed. It requests the asset again, so a missing
  file that now exists is picked up.
- Playing a sound that failed to load is a `bad_state` error carrying the load `error`. It is
  not `not_found`. Its hint, the `hint` of the failed entry in `audio.sounds` / `audio.load` and
  the frame warning name what to do: for a file, `assets.info {"path": ...}` (how the path
  resolves, why it failed) and `assets.reload {"path": ...}` or `audio.load` (load it again after
  fixing or adding it); for a synth key, `audio.synths`.

| Synth kind | Parameters (default) | Character |
|---|---|---|
| `click` | freq 3200, decay 0.012, noise 0.35, gain 0.8, seed | tick, switch, latch |
| `clank` | freq 520, decay 0.4, brightness 0.6, gain 0.8, seed | metal impact (5 inharmonic modes 1 : 2.756 : 5.404 : 8.933 : 13.344) |
| `ratchet` | clicks 8, rate 18, freq 2600, decay 0.008, jitter 0.1, gain 0.7, seed | ratchet, gear train, chain |
| `motor` | rpm 1800, teeth 12, load 0.5, gain 0.6, seed | **1 s seamless loop**; set the pitch with `audio.set_voice` |
| `tone` | freq 440, dur 0.25, wave sine, square, saw or triangle, gain 0.5 | beeps, UI |
| `noise` | dur 0.3, color 0 (white) .. 1 (dark), decay, gain 0.5, seed | hiss, steam, scrape |

`audio.synths` returns every parameter with its range and doc string. Out-of-range or unknown
parameters are errors with a hint, and are never clamped silently.

**Example: the start scene.** In `core:/scenes/sandbox.scene.json`, the `motor` joint entity
carries an `audio.Emitter` with two sounds:

- `hum` plays `synth:motor?rpm=1500&teeth=12&load=0.4&gain=0.5`;
- `reverse` plays `synth:clank?freq=380&decay=0.3`.

Its script (`motor_reverser.lua`) signals `hum` every 60 ticks. Emitter voices never loop, so
the 1 s motor sound restarts each second as a continuous hum. The `camera` entity carries the
`audio.Listener`. The sandbox plugin gives the player marker a spatial emitter for `bump` and
`jump`.

## API

All methods are in group `audio`. None of them changes simulation state, so none is
`.mutates()`. Scripts may call `audio.play/stop/set_voice/set_bus/synths` (output the
simulation never reads back), but their replies and errors (an ended voice, a sound still
loading) are host state: use `gv.try_call` and never branch on them, or prefer
`audio.Emitter` + signals. `audio.voices/status/sounds/load` are `host` (refused from hooks).

| Method | Params | Returns / notes |
|---|---|---|
| `audio.play` | `sound`, `volume` 0..4, `pan` -1..1, `pitch` 0.05..8, `loop` (default: the sound's hint; motor loops), `bus` | `{voice, sound (canonical), state playing\|pending, loop, duration_s}`. An asset that is still loading gives `pending`, and it starts when ready. |
| `audio.stop` | exactly one of `voice`, `sound`, `bus` or `all: true`; `fade` s (default 0.01, max 10) | `{stopped: [ids]}` |
| `audio.set_voice` | `voice`, any of `volume` / `pan` / `pitch` (smoothed, about 4 ms) | updated voice |
| `audio.voices` | `bus?` | `{count, voices: [{voice, sound, state, bus, volume, pan, pitch, loop, duration_s, elapsed_s, entity}]}` |
| `audio.set_bus` | `bus` master\|sfx\|music\|ui, `volume` 0..4 | bus gains |
| `audio.status` | – | `output {backend, sample_rate, channels, suspended}`, `mixer_rate`, `buses`, `voices`, `pending`, `max_voices`, `sounds {ready, loading, failed, bytes, synth_bytes}`, `mixer {frames_rendered, seconds_rendered, active_voices, peak, clipped, events_dropped, callbacks, cpu_load}`, `stats {played, finished, stopped, stolen, rejected, emitter_plays, emitter_merged, emitter_dropped, load_failures, queue_full, sounds_evicted, sounds_reloaded}`, `warnings` (distinct, first 32; each also logged once at target `audio`) |
| `audio.sounds` | – | bank: `ready` / `loading` / `failed` with format, channels, rate, duration and bytes |
| `audio.synths` | – | kinds and parameters |
| `audio.load` | `sounds: [...]` (max 256) | preloads or synthesizes so the first play is instant, and retries sounds that failed; per-sound entry (a failure is reported in place with `error` + `hint`, the call itself succeeds) |
| `audio.render_offline` | `seconds` (0, 60], `channels` 1\|2, `sample_rate?` 8000..192000, `wav` (≤ 10 s) | **control-only.** Renders from the unattached mixer and returns `{frames, sample_rate, channels, peak, rms, clipped, hash, voices_before, voices_after, wav_base64?}`. `hash` is FNV-1a of the f32 output bits. It is a `bad_state` error while a live device owns the mixer. |

**Errors** are structured `ApiError`s, each with a `hint`. Examples:

- Unknown sounds get `similar` suggestions.
- Wrong synth parameters return the valid range and doc string.
- Out-of-range numbers say what range is allowed.
- `audio.stop` with zero or several selectors explains how to pick one.

**Engine-facing functions:** `take_mixer`, `set_output(OutputInfo)`, `set_suspended`,
`detach_output`, `set_virtual_output`, `insert_sound`, `render_offline`, `spatialize`.

## Systems / stages

| Stage | Order | System | What it does |
|---|---|---|---|
| PostTick | `i32::MAX - 100` (before events are cleared at `i32::MAX`) | `audio.emitters` | Reads this tick's `core::Signal`s, matches them against `audio.Emitter`s and computes volume (`volume_from`, spatial falloff, `min_volume`), pan and pitch (+ jitter). It merges plays of the same sound and bus within a tick, keeping the loudest, caps them at 16 plays per tick, and sends them to the mixer. Plays are skipped (and counted as dropped) while the output is suspended. |
| Frame | -900 | `audio.update` | Every 60 frames it preloads (and marks as used) the emitter sounds. Every frame it polls asset loads and changed assets (decode, then start pending voices; an emitter play still pending after 30 frames is dropped), advances the in-process mixer on the virtual clock, drains voice-end events, drops idle bank entries (every 60 frames, or at once over the synth budget), and sets the perf gauge `audio.voices`. |

The mixer works in 256-frame blocks:

- per voice: linear-interpolation resampling by `pitch × src_rate / out_rate`, a balance pan
  law for stereo sources and per-sample smoothed gain;
- linear fade-out on stop;
- each bus has a smoothed gain;
- master gain, then a soft limiter (identity up to 0.75, smooth knee to ±1);
- mono, stereo and more-than-2-channel output mapping.

When all 64 slots are busy, a new voice steals the oldest non-looping voice. If every slot holds a
looping voice, the new voice is rejected (`EndReason::Rejected`).

## Determinism

- The simulation never reads audio state, and `AudioRuntime` is a runtime resource, so it is
  excluded from snapshots and hashes. `audio_never_changes_simulation_state` checks that the
  state hash is identical with and without audio API activity.
- Emitters read `Signal`s and components and only write to `AudioRuntime`.
- Emitter `pitch_jitter` is derived from `(tick, entity, signal name)`, not from `core.Rng`. It is
  reproducible and does not consume simulation randomness.
- The audio output itself is deterministic:
  - `synth` and the mixer use `dmath` (sin, cos, exp2, exp, noise, soft clip and limiter built
    only from `+ - * /` and `floor`, never platform libm);
  - there are no HashMaps;
  - FNV hashing is applied over the f32 bits.
- `GOLDEN_RENDER_HASH` (`1ef515a180be6acf/68653562f251f6e1`) is identical natively and under
  wasm/node. It covers four voices (clank, looping motor, a resampled WAV on the music bus,
  ratchet on ui), a bus gain, a pitch change and a fade.
- The **virtual real-time clock** and the device callback depend on wall time. They decide *when*
  audio is heard, never *what* the simulation does.

## Measured

Release build on an Apple Silicon Mac, measured with
`cargo run -p gv_audio --release --example mixer_bench`. Output is 512-frame stereo buffers at
48 kHz (a real-time budget of 10.67 ms). Voices are looping and resampled from mixed mono and
stereo sources, across all buses.

| Voices | µs per buffer | Share of real time |
|---|---|---|
| 0 | 4.9 | 0.05 % |
| 1 | 6.9 | 0.07 % |
| 16 | 43 | 0.40 % |
| 32 | 63 | 0.59 % |
| 64 (max) | 137 | 1.28 % |

That is about 4–6 ns per voice-frame.

Synthesis runs once per canonical key:

| Synth kind | Audio length | Render time |
|---|---|---|
| clank | 2.4 s | 3.6 ms |
| motor loop | 1 s | 0.66 ms |
| click, tone, ratchet, noise | – | < 0.1 ms each |

Decoding takes 4.7 ms for a 2 s stereo Ogg (11 KB) and 0.67 ms for a 2 s mono 16-bit WAV.
The live device natively is CoreAudio at 48 kHz with 2048-frame buffers.

## Tests

```
cargo test  -p gv_audio    # 21 unit + 15 integration
cargo wtest -p gv_audio    # 20 unit + 15 integration under node (cross_thread_order_preserved needs threads); same golden hash
```

- **Unit tests:**
  - mixer: play, pan and finish; resampling; looping with fade; steal and reject; bus gains and
    limiter bounds; set and unknown ids;
  - SPSC ring: FIFO and full; drop; cross-thread order;
  - synth: validation and canonical form; every kind bounded; motor loops seamlessly; clank
    decays; describe;
  - dmath: compared against libm; soft clip monotonic and bounded; deterministic noise;
  - sound: WAV round trip; malformed data is an error, not a panic; bad shapes are rejected.
- **Integration tests (`tests/audio.rs`):**
  - golden offline render;
  - voices end and status reports;
  - WAV output round trip;
  - the Ogg and QOA test files decode;
  - every API error has a hint;
  - emitters merge plays;
  - spatial panning and attenuation;
  - suspended output skips emitter sounds;
  - audio never changes the simulation state hash (including across a snapshot round trip);
  - the virtual output advances on the clock;
  - `insert_sound` with custom keys;
  - idle synth sounds are evicted (budget and TTL) and rendered again, while playing ones stay;
  - a burst of 3000 plays loses no voice end (exact counters, no ghost voices);
  - replaced/hot-reloaded and fixed sounds are decoded again, including a missing file that is
    created and reloaded through `assets.reload`.

## Known limits

- There is no streaming. A sound is decoded fully into memory (max 20 M samples) on the main
  thread when first used, so long music tracks cause a hitch on first play. Use `audio.load`
  ahead of time, and prefer QOA for music.
- There are no looping or ambient emitters (for example a motor tied to an entity's speed).
  Use `audio.play` + `audio.set_voice` from game code or scripts for now.
- Spatialization is 2D stereo balance and distance falloff only. There is no doppler, reverb or
  HRTF.
- Resampling is linear interpolation. It is good enough for SFX, and audible aliasing only shows
  at high pitch on bright sounds.
- On the web, audio starts only after a user gesture. Emitter sounds during that time are
  dropped, not queued.
