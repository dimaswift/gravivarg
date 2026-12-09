# Audio (gv_audio)

## Purpose

gv_audio is the platform-agnostic sound layer:

- a real-time-safe **mixer** (64 voices, 4 buses, resampling, smoothing, limiter);
- **decoders** for WAV (hound), Ogg Vorbis (lewton) and QOA (qoaudio);
- **procedural mechanical sounds** (`synth:<kind>?k=v`);
- **emitters** that turn simulation `Signal`s into sounds;
- **one-shots at a world position** (`audio.play {pos}`, `gv_audio::play_at`), heard by the
  listener from where they start;
- **held loops** (`gv_audio::hold`): a looping voice for as long as a game system holds its
  key, heard in every frame from where it is now;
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
| `audio.Listener` | component | `range` 30 m (silent beyond), `inner` 3 m (full volume within), `pan_width` 10 m (offset that pans fully). The first listener with a `core.Transform2D` wins: it hears spatial emitters, positioned plays and held loops. |
| `AudioRuntime` | runtime resource (never serialized or hashed) | sound bank, voice mirror, held loops, mixer control side, output info, counters, warnings |

Both components are ordinary serialized simulation state, so they are part of snapshots and of
the state hash.

**Sounds** are named by a reference string:

- `synth:<kind>?k=v&...`: procedural, rendered once at 48 kHz and cached under its canonical key
  (parameters sorted, all values explicit).
- `<package>:/<path>.wav|.ogg|.qoa`: loaded through gv_assets (`Priority::Normal`, never
  gating the simulation) and decoded on the main thread.
- Keys registered by the game with `insert_sound(app, key, SoundData)`.

**The sound bank is bounded and follows its assets:**

- Some sounds are dropped after 600 frames without a play, load, emitter reference or hold:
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
| `thud` | freq 180 (40..2000), decay 0.08, drop 0.5, noise 0.3, brightness 0.4, gain 0.8, seed | dull hit: wood, plastic, rubber, a part landing on the bench. A sine body that starts at freq × (1 + drop) and settles at freq within a fifth of its decay, the second bar mode (× 2.756, level 0.35 × brightness, dying 2.5 times sooner), and a few ms of contact noise through a two-pole low-pass (300 Hz at brightness 0 .. 6 kHz at 1) |
| `clink` | freq 2600 (500..12000), decay 0.04, spread 1 (0.2..2), gain 0.7, seed | glass, ceramic, a small bright piece of metal. Four partials at freq × (1 + spread × 0, 1.32, 3.25, 5.63), each at a seeded phase, the upper ones detuned by up to 2 % and dying sooner, a 0.25 ms attack, and 2 ms of noise with its lows taken out |
| `shatter` | pieces 14 (1..64), dur 0.6 (0.05..2), freq 2600, decay 0.05 (0.005..0.2), spread 0.7 (± octaves, 0..2), gain 0.8, seed | something breaks into pieces. A crack of white noise (gone in 30 ms), then `pieces` three-partial clinks: piece k lands at dur × u² with u in its own slice of 0..1 (half of them in the first quarter of `dur`), at freq × 2^(±spread), quieter the later it lands, ringing 0.5 .. 1 of `decay`. The peak is 0.9 × gain |
| `snap` | freq 220 (60..2000), decay 0.06, crack 0.7, gain 0.8, seed | a joint or a rod breaks. 1 ms .. 3 ms of white noise (longer and louder with `crack`) that falls to nothing while a low sine body comes in under it, 40 % sharp at first |
| `arc` | freq 100 (40..400), hiss 0.6 (0..1), crackle 0.4 (0..1), gain 0.7, seed | **3 s seamless loop** of an electric arc, a weld burning. A buzz at `freq` (twice the mains): a sawtooth of its harmonics below 5 kHz (32 at most), so one sharp edge a cycle, the arc striking again. A hiss: white noise between two 2 kHz high-passes and two 8 kHz low-passes (two poles each), whose level follows the cycle of the buzz: full at the strike, a quarter of that before the next; at `hiss` 1 it is as loud as the buzz. A crackle: 60 × `crackle` pops a second at moments the seed picks, each a burst of noise that dies with a time constant of 0.15 to 1.95 ms |
| `hum` | freq 50 (20..400), harmonics 0.5 (0..1), gain 0.5, seed | **2 s seamless loop** of something electrical that is on: a transformer, a charger, an idle motor. A fundamental and the odd harmonics 3, 5, 7 and 9 at 0.7, 0.45, 0.25 and 0.12 of it (× 2 × `harmonics`), and the same again half a hertz higher at 18 %, so the two beat once in the loop. The seed is the phase of every partial: the rms is the same for every seed |

`audio.synths` returns every parameter with its range and doc string. Out-of-range or unknown
parameters are errors with a hint, and are never clamped silently.

`decay` is a time constant everywhere: a sound is given 8 of them (click 7, clank 6) and ends.
The four impact kinds (thud, clink, shatter, snap) end the same way, whatever their parameters
(`synth::settle`, tested at both ends of every range):

- every sample is finite and within ±1, and the sound is shorter than 4 s (thud, clink and
  snap: 8 × decay + 5 to 10 ms, at most 3.21 s; shatter: dur + 8 × decay + 10 ms, at most
  3.61 s);
- the last 4 ms fade to zero: the last 2 ms stay below 1e-3 (measured: at most 1.4e-4);
- there is no offset: a 20 Hz DC blocker and one raised-cosine bump over the whole sound leave
  a mean below 1e-9 of the peak (the test asks for 1e-3);
- `gain` is applied last, to a sound held within full scale: the peak is at most `gain`, and
  the same sound at another gain is the same samples times that gain (tested bit for bit).
  At the defaults nothing is held (peaks 0.65 to 0.90 at gain 1);
- a `seed` changes the take (noise, phases, detune, where and how the pieces of a shatter
  land), never the length. At the defaults, and for the recipes the game ships, its rms
  stays within 0.6 .. 1.6 of seed 1 (measured over 200 seeds: 0.62 .. 1.28 for a shatter,
  within 6 % for the other three kinds). Where a parameter leaves one random thing to carry
  the whole sound it is wider, up to 0.85 .. 2.0: a thud that is all contact noise
  (`noise=1`: 0.86 .. 1.69) and a shatter of one piece (`pieces=1`: 0.88 .. 2.0).

The three loop kinds (motor, arc, hum) loop unless a play says `loop: false`. `arc` and `hum`
are made to be held (see "Held loops"), and are the same at both ends of every range, at all
minima, all maxima and 8 mixed corners (`loop_kinds_are_bounded_centred_and_seamless_at_every_end`,
38 renders):

- every sample is finite and within ±1; the peak is at most `gain` (an arc's sum passes
  through the limiter curve, identity below 0.75, before `gain`), and the same loop at another
  gain is the same samples times that gain (tested bit for bit);
- the loop has no seam. A whole number of cycles fills it (an arc: cycles of a whole number of
  samples, as many as come nearest to 3 s, 1190 cycles of 121 samples at `freq=397`; a hum:
  the whole number of cycles nearest to 2 s, 101 cycles in 96 382 samples at `freq=50.3`), an
  arc's hiss is run in over the end of the loop and a pop near the end runs on into the
  start. The step from the last sample to the first is at most 1.5 times the largest step
  inside (measured: at most 1.0, the strike of a bare buzz), and the loop is cut where its
  level is steadiest (`synth::cut_where_steady`), so the level of 20 ms windows moves no
  further across the seam than between two neighbouring windows somewhere inside (measured:
  at most 0.055 of the largest move inside);
- there is no offset: the mean is below 1e-3 of the peak (measured: at most 8.9e-7);
- a `seed` is another take of the same length: a hum of the same rms to four digits, an arc
  within 5 % in rms and 0.6 .. 1.7 in peak (its loudest pop on a crest of the hiss is another
  one).

**Example: the start scene.** In `core:/scenes/sandbox.scene.json`, the `motor` joint entity
carries an `audio.Emitter` with two sounds:

- `hum` plays `synth:motor?rpm=1500&teeth=12&load=0.4&gain=0.5`;
- `reverse` plays `synth:clank?freq=380&decay=0.3`.

Its script (`motor_reverser.lua`) signals `hum` every 60 ticks. Emitter voices never loop, so
the 1 s motor sound restarts each second as a continuous hum. The `camera` entity carries the
`audio.Listener`. The sandbox plugin gives the player marker a spatial emitter for `bump` and
`jump`.

## Playing at a point

A one-shot can come from a place in the world without an `audio.Emitter`:

- **`audio.play {sound, pos: [x, y]}`** (agents, scripts, the console). The first
  `audio.Listener` with a `core.Transform2D` hears it once, when the play is asked for, through
  the same `spatialize` as spatial emitters: the gain of the distance multiplies the stated
  `volume`, the pan is fixed for the life of the voice, and the reply says both (`gain`, `pan`).
  At or beyond the listener's `range` nothing is started: the reply is `state: "inaudible"`,
  `voice: null`, and `stats.inaudible` counts it (the sound is still checked, so a wrong one is
  an error there too). Without a listener it plays centred at the stated volume, as a spatial
  emitter does. `pos` must be two finite numbers within ±1e6; `pos` together with `pan` is an
  error that says to pick one. A positioned play is exactly the unplaced play at
  `volume × gain` and that `pan` (the test compares the render hashes).
- **`gv_audio::play_at(app, sound, pos, volume, pitch, bus) -> PointPlay`** for game systems
  that start many one-shots (impacts, breaks). It never returns an error into a system and
  never loops. It follows the rules of emitter plays: skipped and counted while the output is
  suspended; an asset still loading after 30 frames is dropped; a sound that failed or does
  not exist gives one warning for that sound, not one per play. A play nobody would hear (at or
  beyond the range, or a volume of 0) costs no bank lookup and no voice. Numbers out of range
  are brought into it (volume 0..4, pitch 0.05..8); numbers that are not finite drop the play.
  It does not merge or cap plays: its caller decides how many a tick is worth.
  Every call lands in exactly one of `stats.point_plays` (sent to the mixer; a pending one
  when it starts), `stats.inaudible` and `stats.point_dropped`.
- From Rust with a reply: `gv_audio::play(app, sound, PlayOpts {pos: Some(..), ..})`, or
  `AudioRuntime::play(assets, ears, sound, opts)` with `gv_audio::ears(&world)`.
  `gv_audio::hear(ears, pos)` is the gain and pan alone.

Both only read the world and write `AudioRuntime`: the state hash is the same with and
without them.

## Held loops

A sound that lasts as long as something lasts (a weld burning, a charger that is on, a motor
that turns) is **held**: a game system says in every frame what should be sounding now, and
`audio.update` makes it so. (The game's holder is `effect.loops`, Frame -940: the loop of
every `effect.Stream` that is on, keyed by its entity; effect.md, "Streams".)

```rust
// from a Frame system that runs before `audio.update` (order -900), in every frame
gv_audio::hold(app, key, Hold { sound: "synth:arc", pos, volume: 0.8, pitch: 1.0,
                               bus: Bus::Sfx, fade_in: 0.03, fade_out: 0.08 });
gv_audio::hold(app, key, Hold::at("synth:hum", pos));   // volume 1, pitch 1, sfx, default fades
```

`key` is any `u64` its caller picks, one per thing that sounds (for example a hash of an
entity and of what it is doing). `hold` only records what was asked; the last hold of a key
in a frame counts. A hold lasts one frame, so the system that holds is a Frame system and holds
in every frame: one that holds from a tick stage lets go in every frame that runs no tick
(a display faster than the simulation, a pause). A Frame system that runs after
`audio.update` is heard one frame later. Once a frame, `audio.update` reconciles:

- **A key held for the first time** starts a looping voice (whatever the sound's own loop hint
  says) that rises on a straight line from silence over `fade_in` (0.03 s by default).
- **While it is held** its volume, its pitch and where it is follow what is held. The first
  `audio.Listener` with a `core.Transform2D` hears it in every frame through the same
  `spatialize` as everything else, so a loop is heard moving and so is a listener that moves:
  `volume × gain` and the pan go to the mixer when they changed and are smoothed there (about
  4 ms), the pitch glides (20 ms time constant, sample by sample). Without a listener it is
  centred at its volume. Only what changed is sent: a loop that stands still costs no command.
- **A key that was not held in a frame** falls on a straight line over `fade_out` (0.08 s by
  default), its voice ends, and nothing of it is remembered. Held again later, it is a new
  voice. Whether a loop sounds while the simulation is paused is its caller's business: a
  system that goes on holding in paused frames is heard, one that stops gets the fade.
- **At or beyond the listener's range, or at volume 0,** a held key keeps no voice and its
  sound is not even looked up; the voice starts when it comes into range and fades out when it
  leaves.
- **At most 16 voices** (`MAX_HELD_VOICES`) are spent on held loops, those that are still
  fading out included. The loudest have them, by `volume × gain`; a key that has a voice counts
  for 1.25 times its level (`HELD_HYSTERESIS`), so two that are nearly equal do not swap in
  every frame. A key that takes over waits for the voice it takes to finish its fade (five
  frames at 60 Hz with the default fade).
- **A key whose sound or bus changes** fades the old voice out while the new one fades in.
  Another spelling of the same sound (`synth:hum` and `synth:hum?freq=50`) is the same sound.
- **A restore** (`PostRestore`, system `audio.release_held`) fades every held voice and forgets
  every hold: what was held belongs to the world that was replaced, and the holds of the next
  frame start again. The same goes for anything else that ends a voice or begins to stop it
  (`audio.stop`, a device that went away): the key notices in the next frame (`held_lost`)
  and starts another voice; a voice somebody stopped ends as it was told to.

`hold` never returns an error into its caller and follows the rules of emitter plays:

- while the output is suspended nothing is sent: held keys are counted as dropped, voices that
  sounded stay as they are, and a key let go in the meantime is let go when the output is back;
- a sound that is still loading starts in the frame it is there (dropped until then, no
  warning);
- a sound that failed or does not exist is one warning for that sound (the text an
  `audio.play` of it gives, with its hint), not one a frame and not one a key; it is asked
  for again every 60 frames;
- numbers out of range are brought into it (volume 0..4, pitch 0.05..8, fades 0..10 s); a
  hold with a number that is not finite is not held (one warning), and its voice fades;
- more than 4096 keys (`MAX_HELD_KEYS`) are dropped and counted (one warning);
- a full command queue (a device that is not running) drops the start for that frame, keeps
  the mirror at what the mixer has, and owes a fade until it can be sent.

**How the 64 mixer slots are shared.** Held loops take at most 16 of them, fades included, so
one-shots always have at least 48. A held voice loops, and the mixer never steals a looping
voice: a burst of one-shots that finds all 64 slots busy steals the oldest one-shots, never a
held loop. A held loop that finds all 64 busy steals the oldest one-shot. Only if all 64 loop
(`audio.play {loop: true}` 64 times) is a held loop refused: one warning, `stats.rejected`,
and it asks again every 60 frames.

**Counters** (`audio.status`). Every key held in a frame lands in exactly one of
`stats.held_heard` (it had a voice), `held_inaudible` (out of earshot or volume 0),
`held_capped` (audible, but not among the 16 or waiting for a fade to end) and `held_dropped`
(suspended, loading, failed, not a number, over 4096 keys, a full queue). Voices are counted in
`held_started`, `held_faded` and `held_lost`; always `held_started = held_faded + held_lost +
the voices that sound for held keys now`. `held {keys, voices, fading, max_voices}` is the
last frame. `audio.voices` marks the voice of a held loop with `held`, its key as 16 hex
digits; one that is `stopping` is a fade-out. What `audio.set_voice` sets on such a voice
lasts until the next frame.

Holding only writes `AudioRuntime`: the state hash is the same with and without it, with and
without an output (`held_loops_never_change_simulation_state`).

## API

All methods are in group `audio`. None of them changes simulation state, so none is
`.mutates()`. Scripts may call `audio.play/stop/set_voice/set_bus/synths` (output the
simulation never reads back), but their replies and errors (an ended voice, a sound still
loading) are host state: use `gv.try_call` and never branch on them, or prefer
`audio.Emitter` + signals. `audio.voices/status/sounds/load` are `host` (refused from hooks).
Every method declares its result (`rpc.discover {group: "audio"}` shows the schema, an agent
program sees the return type), and the game's tests/api_results.rs holds every reply of the
group to what is declared.

| Method | Params | Returns / notes |
|---|---|---|
| `audio.play` | `sound`, `volume` 0..4, `pan` -1..1, `pitch` 0.05..8, `loop` (default: the sound's hint; motor, arc and hum loop), `bus`, `pos` `[x, y]` (each within ±1e6; not together with `pan`) | `{voice, sound (canonical), state playing\|pending\|inaudible, loop, duration_s}`, and with `pos` also `{gain, pan}`: what the listener heard (the voice plays at `volume × gain`). An asset that is still loading gives `pending`, and it starts when ready. `inaudible` (a `pos` at or beyond the listener's range) starts nothing: `voice` is `null`. `{pos, loop: true}` is heard from where it started for as long as it plays: a loop that should follow its place is a held loop (Rust: `gv_audio::hold`). |
| `audio.stop` | exactly one of `voice`, `sound`, `bus` or `all: true`; `fade` s (default 0.01, max 10) | `{stopped: [ids]}`. A voice that is fading already goes on from the level it has: a shorter fade ends it sooner, a longer one changes nothing. The key of a held loop whose voice is stopped starts another in the next frame. |
| `audio.set_voice` | `voice`, any of `volume` / `pan` / `pitch` (smoothed, about 4 ms) | updated voice. On the voice of a held loop it lasts until the next frame. |
| `audio.voices` | `bus?` | `{count, voices: [{voice, sound, state, bus, volume, pan, pitch, loop, duration_s, elapsed_s, entity, pos?, held?}]}` (`pos`: positioned plays, where they started, and held loops, where they are now; `volume` and `pan` are what was heard from there. `held`: the key of a held loop as 16 hex digits) |
| `audio.set_bus` | `bus` master\|sfx\|music\|ui, `volume` 0..4 | bus gains |
| `audio.status` | – | `output {backend, sample_rate, channels, suspended}`, `mixer_rate`, `buses`, `voices`, `pending`, `max_voices`, `sounds {ready, loading, failed, bytes, synth_bytes}`, `mixer {frames_rendered, seconds_rendered, active_voices, peak, clipped, events_dropped, callbacks, cpu_load}`, `held {keys, voices, fading, max_voices}` (held loops as of the last frame), `stats {played, finished, stopped, stolen, rejected, emitter_plays, emitter_merged, emitter_dropped, point_plays, point_dropped, inaudible, held_started, held_faded, held_lost, held_heard, held_inaudible, held_capped, held_dropped, load_failures, queue_full, sounds_evicted, sounds_reloaded}`, `warnings` (distinct, first 32; each also logged once at target `audio`) |
| `audio.sounds` | – | bank: `ready` / `loading` / `failed` with format, channels, rate, duration and bytes |
| `audio.synths` | – | kinds and parameters |
| `audio.load` | `sounds: [...]` (max 256) | preloads or synthesizes so the first play is instant, and retries sounds that failed; per-sound entry (a failure is reported in place with `error` + `hint`, the call itself succeeds) |
| `audio.render_offline` | `seconds` (0, 60], `channels` 1\|2, `sample_rate?` 8000..192000, `wav` (≤ 10 s) | **control-only.** Renders from the unattached mixer and returns `{frames, sample_rate, channels, peak, rms, clipped, hash, voices_before, voices_after, wav_base64?}`. `hash` is FNV-1a of the f32 output bits. It is a `bad_state` error while a live device owns the mixer. |

**Errors** are structured `ApiError`s, each with a `hint`. Examples:

- Unknown sounds get `similar` suggestions.
- Wrong synth parameters return the valid range and doc string.
- Out-of-range numbers say what range is allowed.
- A `pos` that is not finite or further out than ±1e6 names the component at fault; `pos` with
  `pan` says to pick one.
- `audio.stop` with zero or several selectors explains how to pick one.

**Engine-facing functions:** `take_mixer`, `set_output(OutputInfo)`, `set_suspended`,
`detach_output`, `set_virtual_output`, `insert_sound`, `render_offline`, `spatialize`, for
sounds at a place `play`, `play_at`, `ears`, `hear` (see "Playing at a point"), and for loops
`hold(app, key, Hold)`, `Hold::at(sound, pos)`, `AudioRuntime::hold` and
`AudioRuntime::held_voice(key)` (see "Held loops"). Nothing of held loops is in the scripting
API: a script has `audio.play {loop: true}` and `audio.set_voice`.

## Systems / stages

| Stage | Order | System | What it does |
|---|---|---|---|
| PostTick | `i32::MAX - 100` (before events are cleared at `i32::MAX`) | `audio.emitters` | Reads this tick's `core::Signal`s, matches them against `audio.Emitter`s and computes volume (`volume_from`, spatial falloff, `min_volume`), pan and pitch (+ jitter). It merges plays of the same sound and bus within a tick, keeping the loudest, caps them at 16 plays per tick, and sends them to the mixer. Plays are skipped (and counted as dropped) while the output is suspended. |
| Frame | -900 | `audio.update` | Every 60 frames it preloads (and marks as used) the emitter sounds. Every frame it polls asset loads and changed assets (decode, then start pending voices; an emitter or `play_at` play still pending after 30 frames is dropped), reconciles the held loops with what was held since the last frame (see "Held loops"; systems that hold run before it), advances the in-process mixer on the virtual clock, drains voice-end events, drops idle bank entries (every 60 frames, or at once over the synth budget), and sets the perf gauge `audio.voices`. |
| PostRestore | 0 | `audio.release_held` | Fades every voice of a held loop and forgets every hold. |

The mixer works in 256-frame blocks:

- per voice: linear-interpolation resampling by `pitch × src_rate / out_rate`, a balance pan
  law for stereo sources and per-sample smoothed gain;
- linear fade-out on stop (a voice that is stopped again while it fades goes on from the
  level it has, at the steeper of the two slopes);
- for a voice that asks for it (held loops do): a linear fade-in from silence, and a pitch that
  glides sample by sample instead of stepping once a block;
- each bus has a smoothed gain;
- master gain, then a soft limiter (identity up to 0.75, smooth knee to ±1);
- mono, stereo and more-than-2-channel output mapping.

When all 64 slots are busy, a new voice steals the oldest non-looping voice. If every slot holds a
looping voice, the new voice is rejected (`EndReason::Rejected`). Held loops loop, so nothing
steals them, and they are held to 16 slots ("Held loops" says how the 64 are shared).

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
- `GOLDEN_SYNTH_HASHES` pins the PCM of the first ten synth kinds and
  `GOLDEN_LOOP_SYNTH_HASHES` that of `arc` and `hum`, natively and under wasm/node: one hash
  at the defaults and one over every parameter at its minimum and its maximum in turn.
- `GOLDEN_POINT_RENDER_HASH` (`b439363504ed78b4/b0d0fd865c47bc7b`) covers positioned plays of
  the four impact kinds and a clank around a listener, with the gains and pans they reported.
- A positioned play reads `audio.Listener` and `core.Transform2D` and writes only
  `AudioRuntime`; its gain and pan come from `spatialize` (`+ - * /` and an IEEE `sqrt`).
- `GOLDEN_HELD_RENDER_HASH` (`df0034160c600c9a/7.4.327`, tests/held.rs) covers 120 frames of
  held loops around a listener: an arc that passes it, a hum whose pitch glides, a motor on
  another bus and another sound under its key, a one-shot, a listener that jumps and a
  restore; with its counters (7 voices started, 4 faded, 327 keys heard).
- Held loops are a `BTreeMap` by key, ranked by `total_cmp` and then by key; what is heard of
  them depends on the frames that run (a hold is per frame), never the simulation on them.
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

Synthesis runs once per canonical key (the first render of each, as the first play pays it):

| Synth kind | Audio length | Render time |
|---|---|---|
| clank | 2.4 s | 3.6 ms |
| motor loop | 1 s | 0.66 ms |
| click, tone, ratchet, noise | – | < 0.1 ms each |
| thud | 0.65 s | 0.46 ms |
| clink | 0.325 s | 0.42 ms |
| shatter | 1.01 s | 2.7 ms |
| snap | 0.488 s | 0.28 ms |
| shatter, the largest (`pieces=64&dur=2&decay=0.2`) | 3.61 s | 46 ms |
| arc loop | 3 s | 3.1 ms |
| hum loop | 2 s | 2.8 ms |

Measured: thud 0.46 ms, clink 0.42 ms, shatter 2.7 ms, snap 0.28 ms at their defaults (the
first render in a release build, three runs of `mixer_bench`: 0.46 to 0.49, 0.41 to 0.42, 2.7
to 3.1, 0.28 to 0.30 ms; the best of 20 more renders: 0.45, 0.35 to 0.36, 2.7, 0.28 ms; the
largest shatter 46 to 47 ms; in the same runs clank took 2.5 to 2.7 ms and the motor loop
0.61 to 0.65 ms).

Measured: arc 3.1 to 3.6 ms and hum 2.7 to 2.9 ms at their defaults (the first render, three
runs of `mixer_bench`; the best of 20 more: 2.9 and 2.7 ms; in the same runs clank took 2.4 to
2.8 ms and the motor loop 0.61 to 0.70 ms).

Held loops cost the main thread, per frame, every `hold` and the reconciliation (the same
runs; hums spread over 68 m by 12 m around a listener that walks 13 m in the 660 frames, so
the voices change; with 16 keys 10 are in earshot at the end, with more all 16 voices are
spent; no sound is rendered):

| Keys held | µs per frame | Per key |
|---|---|---|
| 16 | 0.5 | 29 ns |
| 100 | 4.7 | 47 ns |
| 1000 | 85 | 85 ns |
| 4096 (the most) | 408 | 100 ns |

1000 held keys are 0.5 % of a 16.7 ms frame; the 16 voices they are given cost the mixer what
16 voices cost above.

What the kinds are, in numbers (defaults; `impact_kinds_differ_by_spectrum_and_length` prints
them, identically natively and in wasm). The centroid is the mean frequency weighted by power
(an FFT in the test); "audible" is the time until the sound stays below 1 % of its peak.

| Kind | Length | Audible | Peak | rms | Centroid | Zero crossings |
|---|---|---|---|---|---|---|
| thud | 0.650 s | 0.357 s | 0.541 | 0.0871 | 211 Hz | 182 Hz |
| clank | 2.410 s | 1.619 s | 0.689 | 0.0882 | 689 Hz | 533 Hz |
| clink | 0.325 s | 0.151 s | 0.549 | 0.0488 | 4307 Hz | 2720 Hz |
| shatter | 1.010 s | 0.630 s | 0.721 | 0.0674 | 5515 Hz | 2820 Hz |
| snap | 0.488 s | 0.275 s | 0.524 | 0.0894 | 424 Hz | 246 Hz |

- thud < clank < clink by centroid (211 < 689 < 4307 Hz) and by zero crossings; a shatter is
  audible 4.2 times longer than a clink.
- thud: its first 20 ms cross zero at 200 / 225 / 400 Hz for drop 0 / 0.5 / 2 and it settles at
  180 Hz; its contact noise is centred at 262 / 894 / 4397 Hz for brightness 0 / 0.4 / 1.
- snap: its first millisecond is centred at 8228 Hz (a thud's at 283 Hz), 5 to 50 ms at 239 Hz.
- shatter: energy 89.0 in the crack (30 ms), 102.5 and 28.6 in the two halves of `dur`, 0.08
  after it; its pieces span a band 2579 / 2942 / 4492 Hz wide for spread 0 / 0.7 / 2.
- A source 5 m to the left of the default listener: gain 0.857, pan -0.5, rms 0.2666 left and
  0.1333 right for a 0.5-gain tone; the mirror image on the right.

The loops, at their defaults (`loop_kinds_are_told_apart_by_numbers` and
`loop_kinds_measure_what_the_doc_says` print them, identically natively and in wasm):

| Kind | Length | Peak | rms | Centroid | Zero crossings | Power at 2 to 8 kHz | Level over 100 ms |
|---|---|---|---|---|---|---|---|
| motor | 1.000 s | 0.373 | 0.1881 | 60 Hz | 61 Hz | 0.0001 | 0.1880 .. 0.1883 |
| hum | 2.000 s | 0.323 | 0.1607 | 114 Hz | 53 Hz | 0.0000 | 0.1379 .. 0.1806 |
| arc | 3.000 s | 0.427 | 0.0984 | 1678 Hz | 2377 Hz | 0.2451 | 0.0967 .. 0.1003 |

- motor < hum < arc by centroid (60 < 114 < 1678 Hz); only the arc hisses and crosses zero
  thousands of times a second.
- hum: partials at 50, 150, 250, 350 and 450 Hz at 0.168, 0.118, 0.076, 0.042 and 0.020 and
  nothing at 100 and 200 Hz (a motor has its second harmonic at half its first: 0.225 at
  30 Hz, 0.112 at 60 Hz); its level over 100 ms swells once in the loop, from 0.138 to 0.181,
  while a motor's stays within 0.2 %. Its centroid is 50 / 114 / 162 Hz for harmonics
  0 / 0.5 / 1.
- arc: the buzz is a sawtooth (0.093, 0.047 and 0.031 at 100, 200 and 300 Hz). The hiss by
  tenth of the cycle falls from 0.203 at the strike to 0.055 before the next one (3.7 : 1); at
  `hiss` 1 the hiss and the buzz have the same rms (0.1197 each, 0.1693 together). The share
  of the power at 2 to 8 kHz is 0.012 / 0.245 / 0.452 for hiss 0 / 0.6 / 1. With `crackle`
  0.1 / 0.4 / 1 (measured without hiss) a pop falls in 0.07 / 0.28 / 0.55 of the 5 ms
  windows, at gaps whose spread is 1.9 / 1.2 / 1.1 of their mean (regular pops would have 0);
  with neither crackle nor hiss every cycle is the one before, bit for bit.

A held key, measured on `audio.render_offline` at 60 frames a second (tests/held.rs; a 480 Hz
tone at 0.5, whose rms is 0.3536 and whose largest step from one sample to the next is 0.03141):

- It rises on a straight line: 0.014, 0.037, 0.062 .. 0.332 of level per cycle of the tone,
  0.352 after 0.03 s, then 0.3535 for as long as it is held; let go, it falls 0.349, 0.340 ..
  0.009 and is silent exactly 0.08 s (3840 samples) later. The largest step is 0.03140 while
  it rises, 0.03140 inside and 0.03137 while it falls: no click.
- Volume 1 → 0.5: rms 0.3535, 0.2227 in the frame of the change, 0.1774 one frame on, 0.1768
  after. Pitch 1 → 1.5: 480 Hz, 564.7 Hz in the frame of the change, 706.8 Hz three frames on,
  720.0 Hz after; no step larger than the tone's own.
- A source that passes the listener at an eighth of a metre a frame, 9 / 5 / 2.5 m to the left:
  rms left 0.2133 / 0.3024 / 0.3535 and right 0.0207 / 0.1503 / 0.2641 (far over near 0.097 /
  0.497 / 0.747 for pans of -0.9 / -0.5 / -0.25, gains 0.605 / 0.857 / 1); the mirror image on
  the right. A listener that passes a source that stays renders the same samples.
- 20 keys: the 16 loudest sound (level 0.2432, the sum of their volumes); one without a voice
  that is 1.07 times as loud as the quietest with one changes nothing, at 1.29 times it takes
  over after the five frames of the other's fade; two that wobble around each other for 60
  frames never swap.
- A key that changes its sound: the level over the change is what the two straight fades add
  up to, between 0.937 and 1.168 of one tone.
- A key held every other frame for 600 frames: 300 voices started and 300 faded, at most 3 at
  once, a peak of 0.653, and a largest step of 0.01025 for a 120 Hz tone (a voice cut off at
  that peak would step by 0.65).
- 1000 keys held for 1000 frames, 251 of them out of earshot, the listener walking 25 m and
  back for 700 of them: never more than 16 voices; 93 started, 78 faded, 15 612 key-frames
  heard, 289 899 inaudible, 694 489 capped, none dropped (1 000 000 in all); six frames after
  the last hold no voice is left.
- 64 one-shots started while 16 loops are held: all 64 start, 48 sound, 16 (the oldest of the
  burst) are stolen, and the 16 loops are the voices they were.

Decoding takes 4.7 ms for a 2 s stereo Ogg (11 KB) and 0.67 ms for a 2 s mono 16-bit WAV.
The live device natively is CoreAudio at 48 kHz with 2048-frame buffers.

## Tests

```
cargo test  -p gv_audio    # 39 unit + 54 integration (audio.rs 27, held.rs 16, impact_kinds.rs 3, loop_kinds.rs 5, loop_seams.rs 3)
cargo wtest -p gv_audio    # 38 unit + 54 integration under node (cross_thread_order_preserved needs threads); same golden hashes
```

- **Unit tests:**
  - mixer: play, pan and finish; resampling; looping with fade; steal and reject; bus gains and
    limiter bounds; set and unknown ids; a fade-in rises on a straight line from silence (and a
    voice stopped half way up falls from there); a glide moves the pitch without a step, a
    voice without one steps as before; a second stop goes on from where the fade is;
  - SPSC ring: FIFO and full; drop; cross-thread order;
  - synth: validation and canonical form; every kind bounded; motor loops seamlessly; clank
    decays; describe (every parameter has a range that holds its default, and a doc string);
    the impact kinds at both ends of every parameter, at all minima, all maxima and 12 mixed
    corners (finite, within ±1, under 4 s, the last 2 ms below 1e-3, no offset); their lengths
    follow their parameters; a seed is another take of the same length and level; `settle`;
    the kinds are linear in `gain` and peak under it; what settling costs a bare body; the
    loop kinds at both ends of every parameter and 20 corners (bounded, centred, seamless in
    step and in level), their lengths (whole cycles), their seeds, their gain;
  - runtime: a pending `play_at` starts when its sound arrives (and is counted then), is dropped
    when the sound fails or after exactly 30 frames, while an API play waits; `hear` stays
    within 0..1 and -1..1 for listeners and positions that are not numbers; a held key waits
    for a sound that loads, and asks again only 60 frames after one that failed; a full
    command queue loses no held voice (the start, the volume and the fade arrive later); a
    held sound is not evicted, with or without a voice;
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
  - a burst of 3000 plays loses no voice end (exact counters, no ghost voices), and neither does
    a burst of 3000 `play_at` calls;
  - golden PCM hashes of all twelve synth kinds; the impact kinds differ by centroid, zero
    crossings and length; they play through the API under their canonical keys and refuse
    parameters out of range;
  - positioned plays: pan sign and level left and right of the listener, full volume within
    `inner`, nothing started at or beyond `range`, the stated volume multiplies (the render is
    bit-equal to the unplaced play at the reported gain and pan), no listener, a listener
    without a transform or one that is not a number, hostile positions and `pos` with `pan`
    refused with a hint; a golden render of positioned plays;
  - `play_at`: heard from its place, clamped numbers, nothing started out of earshot or at
    volume 0, non-finite numbers, five kinds of bad sound (one warning each for ten plays), a
    suspended output, a missing file (one warning, then it plays once the file exists), every
    call in exactly one counter;
  - point plays and the new synths never change the simulation state hash (from inside ticks
    and from the API, across a snapshot round trip);
  - replaced/hot-reloaded and fixed sounds are decoded again, including a missing file that is
    created and reloaded through `assets.reload`.
- **Loop kinds (`tests/loop_kinds.rs`):** motor, hum and arc are told apart by centroid, zero
  crossings, hiss, partials and beating; an arc's hiss flares with every strike; its crackle
  is irregular and as dense as asked; the numbers of the table above; both play through the
  API, loop without being told to, come round without a step or a move of the level, and
  refuse parameters out of range.
- **Loop seams (`tests/loop_seams.rs`):** every arc and hum between the ends of each
  parameter and at odd values is finite, within full scale, centred, and comes round
  without a step, a kink or a jump of its level that it does not also have inside; the
  same through the mixer at pitches that put the read position between samples; the loops
  of the effects table and the motor's are told apart also where a parameter brings two of
  them close.
- **Held loops (`tests/held.rs`, through `audio.render_offline`):**
  - the life of a key: it rises within the fade-in, stays, falls to nothing within the
    fade-out, and no step at its start or its end is larger than those inside the sound;
    fades as long as the hold says, fades of no length, numbers out of range or not finite;
  - volume and pitch follow (the pitch is measured), and what `audio.set_voice` sets lasts a
    frame;
  - the pan and the gain follow a source that moves across the listener, and a listener that
    moves renders the same samples;
  - in and out of range, on either side, and volume 0;
  - the cap: 20 keys, the 16 loudest sound, hysteresis when levels cross, a wobble that never
    swaps, never more than 16 voices;
  - a sound that changes (no gap, no click), a bus that changes, another spelling of the same
    sound, the last hold of a frame;
  - a suspended output (also while loops sound, and across a restore);
  - sounds that are none: six kinds of them for 200 frames are six warnings and exact counters;
  - a restore, a voice somebody else stops, a device that goes away;
  - 1000 keys for 1000 frames and then none; 5000 keys; a key held every other frame for 600
    frames;
  - 64 one-shots while 16 loops are held, 16 loops over 64 one-shots, and a mixer whose 64
    slots all loop;
  - the state hash and the snapshot are the same with holds, with holds into a suspended
    output and without;
  - a golden render of a held scene, the same natively and in wasm.

## Known limits

- There is no streaming. A sound is decoded fully into memory (max 20 M samples) on the main
  thread when first used, so long music tracks cause a hitch on first play. Use `audio.load`
  ahead of time, and prefer QOA for music.
- An `audio.Emitter` voice never loops, and a held loop (`gv_audio::hold`) is held from Rust,
  frame by frame: gv_audio has no component that holds one and no method for scripts. The
  game has both: its `effect.Stream` component holds the loop of its effect at its entity's
  place and follows it, and a script switches it with `entity.patch` (or `gv.patch`) on
  `/on` ([effect.md](effect.md), "Streams"). Without the game's plugin a script has
  `audio.play {loop: true}` + `audio.set_voice`, which does not follow a place.
- A positioned play (`audio.play {pos}`, `play_at`) is heard once, where it starts: its gain
  and pan do not follow a source or a listener that moves afterwards, and a play that was out
  of earshot when asked for is never heard, a looping one included. A loop that follows its
  place is a held loop. The position is `[x, y]`: layers (depth) do not attenuate.
- Held loops are what the frames make them. A hold lasts one frame: when frames stop while the
  device goes on (a browser tab in the background), what sounded goes on sounding, unchanged,
  until frames run again. Gain and pan move once a frame and are smoothed over about 4 ms, so
  a fast source at a low frame rate is heard moving in steps of a frame.
- Held loops share 16 voices, fades included. A key that takes a voice over, or that changes
  its sound while all 16 are spent, is silent until the fade it waits for is over (0.08 s by
  default); with more than 16 audible keys the quieter ones are not heard at all
  (`stats.held_capped`), they are not mixed down.
- Two held keys with the same sound that start in the same frame are in phase and add up to
  one louder source (16 identical hums at volume 1 are one hum at 16, which the limiter
  flattens): give things that sound together another `seed` or pitch. Loops start at their
  beginning, there is no start offset.
- The fades of held loops are straight lines, not equal-power curves: across a change of
  sound the level goes down to 0.94 and up to 1.17 of one tone. The pitch glide is fixed at
  20 ms.
- Warnings are per sound and the first 32 distinct ones: a held key whose sound is none is
  told once, however many keys hold it.
- `play_at` neither merges nor caps: 3000 calls in a frame start 3000 voices, of which 64
  survive. Its caller merges and caps (emitters do it themselves: 16 a tick).
- A synthesized sound is rendered on the main thread at its first play or hold. The impact
  kinds take 0.3 to 2.7 ms at their defaults and the two loops about 3 ms each, but a shatter
  grows with pieces × decay: the largest (`pieces=64&dur=2&decay=0.2`) takes 46 ms. Preload
  such a sound with `audio.load`.
- Settling an impact kind costs a bare body (a thud with `noise=0&brightness=0`, a snap with
  `crack=0`) some level: the 20 Hz DC blocker takes 1.2 dB off a 40 Hz body, and from 80 Hz up
  it leaves the second half-wave up to 5 % over the first, so at gain 1 such a sound is scaled
  back to full scale (0.55 dB at 80 Hz, 0.49 dB at 180 Hz, 0.07 dB at 2 kHz). The defaults
  are not scaled.
- Spatialization is 2D stereo balance and distance falloff only. There is no doppler, reverb or
  HRTF.
- Resampling is linear interpolation. It is good enough for SFX, and audible aliasing only shows
  at high pitch on bright sounds.
- On the web, audio starts only after a user gesture. Emitter sounds during that time are
  dropped, not queued.
