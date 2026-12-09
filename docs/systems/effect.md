# Effects (apps/gravivarg, `effect` plugin)

## Purpose

What is heard (and, from stage 3, seen) when something happens. An **effect** is a named
recipe: a sound, one of a few variants, and particle recipes. `effect::emit` puts an effect at
a place with a strength: a **burst**. Two systems make the workshop audible with it: a part
that hits something is heard, and a destroyed body is heard, each as its material says
(`body.Materials`: `effects.impact`, `effects.destroy`). Stage 2 of
[ADR 0009](../adr/0009-core-entities.md) §4.

`apps/gravivarg/src/effect.rs`. Tests: `apps/gravivarg/tests/effect.rs` (natively and in wasm),
cost in `tests/perf.rs`. Content: `packages/core/tables/effects.json`.

**Effects are presentation.** Nothing here writes simulation state: the table is runtime data,
bursts are tick-local events and a runtime pool, and the state hash of a session is the same
with the shipped table, with an empty one and without audio. Particles are read, checked and
counted in this stage; they are drawn from stage 3 on.

**Nobody who built this could hear it.** Every claim below about a sound is a number: an
offline render (`audio.render_offline`: peak, rms, hash), a counter, a measured length or
spectrum.

## Quick start (what an agent sends)

```
call effect.list {}                                   # 11 effects, the impact settings, table files left out
call effect.info {name: "impact_glass"}               # 3 clink variants, volume 0.37, used_by ["glass.impact"]
call effect.emit {effect: "impact_metal", pos: [0, 0.05], strength: 0.6}   # {emitted: true}, whatever the name
call build.spawn {kind: "marble", pos: [0, 0.2], layer: 1}
step 120
call effect.recent {limit: 8}                         # impact_glass + impact_wood at the contact, strength about 0.4
call effect.stats {}                                  # emitted / played / merged / capped / too_old ..., impacts
call audio.render_offline {seconds: 0.5}              # what was started, in numbers (peak, rms, hash)
call effect.define {name: "ping", sound: {ref: "synth:clink?freq=3200", volume: 0.5}}   # control only
```

## The table (`tables/effects.json`)

Every mounted package may have `<package>:/tables/effects.json`. The files are read in package
order through the override stack, with the rules of `tables/materials.json` (body.md):

- A later package **adds** effects and **replaces** an effect of the same name whole.
- A file that cannot be used (not JSON, an unknown field, a value out of range, a sound that is
  not a sound, a name stated twice in the file, more than 1024 effects with the packages below
  it) is **left out whole**, with one warning in the log (target `effect`), and is listed in
  `effect.list` as `skipped: [{file, reason}]`. The other files stand.
- A **bundle adds none**: its file is listed as skipped with the rule ("a bundle adds no
  effects ...; use effect.define").
- The table is **runtime data**: never serialized, never hashed, not in a snapshot or a save.
  It is critical content behind the loading gate `effect` (`engine.wait_ready`; no tick runs
  before it is read, `effect.list` / `effect.info` / `effect.define` answer BAD_STATE with
  `data.loading` until then), and it **follows its files**: a hot reload or `assets.reload`
  reads it again (and drops what `effect.define` added).

```json
{
  "doc": "for people",
  "impact": { "min_speed": 0.1, "full_energy": 0.006, "pitch_mass": 0.01, "pitch_power": 0.3, "refractory_ticks": 6 },
  "effects": {
    "impact_glass": {
      "doc": "Glass hits something: a clink.",
      "sound": { "ref": ["synth:clink?freq=2600&seed=13", "synth:clink?freq=2850&seed=14"], "volume": 0.37, "jitter": 0.05 },
      "particles": [ { "count": 6, "life": 0.3, "speed": 0.4, "shape": "spark", "blend": "add" } ]
    }
  }
}
```

`EffectDef { doc (≤ 400 bytes), sound?, particles: [..8] }`, unknown fields refused.

| `sound` field | Range (default) | Meaning |
|---|---|---|
| `ref` | one string or a list of 1..8 | `synth:<kind>?k=v` (`audio.synths`) or a sound file of a package (`core:/sfx/hit.ogg`); ≤ 256 bytes each. A burst plays one variant. Stored and read back as the list of canonical keys; a synth parameter out of range or a file no package has makes the file unusable |
| `volume` | 0..4 (1) | linear gain at strength 1: a burst plays at volume × its strength |
| `pitch` | 0.05..8 (1) | playback rate, times the pitch of the burst |
| `jitter` | 0..0.5 (0) | the pitch varies by a factor 1 ± jitter from burst to burst |
| `bus` | sfx \| ui \| music \| master (sfx) | mixer bus |

A particle recipe: `count` 1..256 (8; a burst makes count × strength, rounded up), `life`
0.01..10 s (0.4), `speed` 0..100 m/s (0.5), `spread` 0..2π rad (2π), `gravity` -10..10 (1),
`drag` 0..100 1/s (0), `size: [from, to]` 0..1 m ([0.002, 0]), `color: [from, to]` linear
rgba, each 0..16 (white fading out), `blend: add | alpha` (alpha), `shape: spark | puff | dot`
(dot), `stretch` 0..100 (0). Checked when read; this stage only counts them (`particles` in
the counters).

`impact` is one settings object for the impact rule below; a file that states it replaces the
settings from that package on, and what it leaves out is the default. Ranges: `min_speed`
0..100 m/s, `full_energy` 1e-9..1e6 J, `pitch_mass` 1e-6..1e6 kg, `pitch_power` 0..2,
`refractory_ticks` 0..600.

An effect's name is a lower-case letter followed by lower-case letters, digits, `_`, `-` or
`.` (64 bytes at most). Errors of a file's types are serde_json's (`invalid type: string
"NaN", expected f32 at line 1 column 62`): they give the place, not the field.

## Emitting

```rust
effect::emit(app, Emit { effect: "impact_metal", pos, layer, strength, dir, pitch, source }) -> bool
```

- `strength` is kept within 0..1, `pitch` within 0.05..8, `dir` as a unit vector ([0, 0]:
  none). `source` says who emitted: `Api`, `Impact {entity, other}`, `Destroyed(entity)`,
  `Game(name, entity?)`.
- **Inside a tick** it queues a tick-local event `effect::Burst` (`app.events::<Burst>()`).
  A tick keeps its **64 strongest** bursts (ties in the order they were emitted); the rest is
  counted `dropped`.
- **Between ticks** (an agent's `effect.emit`, a tool) it goes straight to the presentation
  pool: nothing is queued that a snapshot would miss. 64 wait there at most, the strongest.
- An **unknown effect name is ordinary input**: counted (`unknown`), plays nothing, and the
  call returns what it returns for a known one. What `emit` and `effect.emit` return never
  depends on the table.
- It returns false, counts `refused` and stores nothing when the position, strength or pitch
  is not a finite number, the position is beyond ±1e6 m, or the name is empty or longer than
  64 bytes. Nothing that is not finite is ever stored or played.
- It writes no simulation state.

## Presentation (runtime: never serialized, never hashed)

| System | Stage, order | What |
|---|---|---|
| `effect.impacts` | PostTick 880 | the tick's `physics.Impact`s become bursts |
| `effect.destroyed` | PostTick 895 | the bodies `body.announce` (890) announced become bursts, before the scripts (900) |
| `effect.collect` | PostTick, last | the tick's bursts go to the pool with their tick and their place in it (strongest first), and into the list of the last 256 (`effect.recent`) |
| `effect.sounds` | Frame -950 | the sounds of the waiting bursts are started (before `audio.update`, -900) |
| `effect.forget` | PostRestore | the pool is emptied |

A frame decides every waiting burst once (`outcome` in `effect.recent`, the counters of
`effect.stats`):

1. Only bursts of the **last two ticks** are heard; older ones are `too_old` (a fast-forward
   of 5 000 ticks without a frame plays nothing afterwards and keeps at most three ticks of
   bursts waiting).
2. An effect the table lacks is `unknown`, one without a sound `silent`; without audio (no
   audio runtime, or its output suspended) the burst is `no_audio`.
3. The variant and the jitter are drawn from **(tick, place in the tick)** by integer mixing,
   never from `core.Rng` (which is state): `volume = recipe volume × strength`, `pitch =
   recipe pitch × burst pitch × (1 + jitter × u)`, u in -1..1. A sound at volume 0 or out of
   the listener's range is `inaudible`.
4. **The same sound is started once in a frame**: the bursts of one effect are one sound, and
   so are bursts of different effects that drew the same sound on the same bus. The loudest
   (volume × the listener's distance gain) wins, the earliest among equals; the others are
   `merged`.
5. The **12 loudest** are started; the rest is `capped`.
6. Each is a point play of gv_audio (`gv_audio::play_at`: attenuated and panned by the
   listener): `played`, `loading` (a file that is not loaded yet), `inaudible` or `failed`.

gv_audio learns nothing about effects or materials: it gets a sound key, a place, a volume, a
pitch and a bus. With `--audio=off` the engine still has its offline mixer, so sounds are
started there and `audio.render_offline` renders them (this is how the tests measure); "no
audio" is an engine without the audio plugin or with a suspended output, where everything is
counted and dropped and nothing panics.

A restore (`snapshot.load`, a loaded save or project: the PostRestore stage), `project.new`
and a world whose tick went back empty the pool: the waiting bursts, the recent list and the
memory of the chatter rule. The counters stay.

## Impacts

**The threshold.** gv_physics publishes a `physics.Impact` for a pair of colliders when the
contact force rises over the lower of their two `impact_threshold`s (physics.md). `body::apply`
writes that threshold for every dynamic body whose mass is known (body.md): what the body
states (`body.Body.impact_threshold`), else **3.5 times its weight at 9.81 m/s²** (whatever
the world's gravity; at least 0.05 N). Fixed bodies get none and take the other's. In the
workshop (gravity 0.981 m/s²) a resting part pushes with 1/35 of its threshold, so rest is
silent; a stack of ten pushes its lowest part with 10/35.

**The rule** (`effect.impacts`), for an impact of impulse I between two bodies of reduced mass
m (a body without a known mass, the bench, is infinitely heavy: m is the other's mass):

```
v = I / m                       the speed they closed at      under min_speed (0.1 m/s): nothing
E = I² / 2m                     the energy the hit took
strength = sqrt(E / full_energy)    at most 1                 full_energy 0.006 J
pitch = (pitch_mass / mass) ^ pitch_power, within 0.5..2      10 g sounds at pitch 1; power 0.3 (libm::powf)
```

- It is judged by the **impulse** of the impact, not its force (the force reads `substeps`
  times higher with more substeps; the workshop runs 8).
- **Each of the two entities** emits the `impact` effect of its material at the contact point,
  on its own layer, along the normal (each its own way), pitched by **its own** mass; both
  have the strength of the hit. An entity without a `body.Body` is made of the default
  material; a hand emits nothing of its own; a material that names no `impact` effect is mute.
- **Chatter.** A pair that made a burst fewer than `refractory_ticks` (6) ticks ago makes
  another only when it hits at least twice as strong.
- Counters (`effect.stats.impacts`): `seen`, `soft` (too slow, or neither has a mass),
  `chatter`, `mute`, `heard`.

**Measured** (tests/effect.rs; the same numbers natively and in wasm, pinned as goldens):

| Scene | Until everything sleeps | Bursts while settling | After that |
|---|---|---|---|
| the workshop's start (the kits fall into place) | 95 ticks | 38 (19 impacts heard, 4 chatter), all in ticks 4..21 | 600 ticks: none, and no impact reported |
| a rover put down with its motors off | 46 ticks | 4 (2 impacts) | none |
| a stack of ten weights | 38 ticks | 8 (4 impacts) | none |

| A marble let go above the bench (origin at 0.04 m + h) | h = 0.02 | 0.05 | 0.1 | 0.15 | 0.2 m |
|---|---|---|---|---|---|
| strength of its one hit (glass + wood, two bursts) | 0.219 | 0.274 | 0.351 | 0.406 | 0.461 |

It is heard once: the bounce is too slow to be heard again. From 0.1 m a steel weight (40 g)
hits more than twice as strong as a screw (2 g) and sounds at pitch 0.66 against 1.62; a
gear_12 (3.2 g) at 1.40 against 0.75 for a gear_32 (26.5 g).

| Running machine | Bursts per second | Sounds started per second |
|---|---|---|
| gear train (12 : 20 teeth), motor at 3 rad/s | 0 (2 when it starts) | 0 |
| gear train, motor at 10 rad/s | 14..20 (strengths 0.07..0.17) | 7..10 |
| rover driving on the bench | 0 (2 when it starts) | 0 |
| rover ploughing through a pile of 86 marbles | 90..116 | 20..33 |

Asserted bounds: a gear train at most 40 bursts and 20 sounds a second, the rover on the
bench at most 12, through the marbles 10..200 bursts and at most 60 sounds a second. A meshing
gear train at 3 rad/s is silent because its teeth close slower than 0.1 m/s; whether a slow
mechanism should tick is a tuning question for someone who can listen.

## Destruction

`effect.destroyed` plays, for every body `body.announce` announced in the tick, the effect its
`destroyed` signal names (`body::destroy_effect`: the one `body.destroy {effect}` stated, else
its material's `destroy` effect), where the body is, on its layer, at strength 1, pitched by
its mass like an impact. It runs after the announcement (890) and before the scripts get the
signal (900) and the body is removed (910). `build.delete` announces nothing and stays silent.

## Content (`packages/core/tables/effects.json`)

| Material | `impact` | `destroy` |
|---|---|---|
| steel, iron | `impact_metal` (clank, 590..660 Hz) | `destroy_metal` (snap) |
| aluminium, brass, copper | `impact_metal_bright` (clank, 930..1040 Hz, brighter) | `destroy_metal` |
| pom | `impact_plastic` (thud) | `destroy_plastic` (snap) |
| rubber | `impact_rubber` (thud, low) | `destroy_rubber` (snap, low) |
| wood | `impact_wood` (thud) | `destroy_wood` (snap) |
| glass | `impact_glass` (clink) | `destroy_glass` (shatter) |

Every effect has three variants (seeds and a few percent of frequency apart) and a jitter of
0.04..0.07. None states particles yet.

**Levels.** Each variant rendered alone, offline (48 kHz), at the listener, pitch 1: the peak
at three strengths for the first variant, then the range over the three variants at strength
1. Length: until the sound has fallen under 1 % of its peak for good. Centroid: the mean
frequency weighted by power. `cargo test -p gravivarg --test effect measure_ -- --ignored
--nocapture` prints the table.

| Effect | Volume | Peak at 0.2 / 0.5 / 1 | Peak (variants) | Rms | Length s | Centroid Hz |
|---|---|---|---|---|---|---|
| `impact_metal` | 0.28 | 0.038 / 0.094 / 0.188 | 0.188..0.210 | 0.032..0.035 | 0.33..0.42 | 695..831 |
| `impact_metal_bright` | 0.3 | 0.039 / 0.097 / 0.195 | 0.190..0.202 | 0.028..0.029 | 0.26..0.30 | 1434..1719 |
| `impact_plastic` | 0.42 | 0.041 / 0.102 / 0.203 | 0.145..0.203 | 0.032..0.041 | 0.09..0.11 | 447..511 |
| `impact_rubber` | 0.3 | 0.042 / 0.104 / 0.208 | 0.197..0.211 | 0.047..0.050 | 0.21..0.25 | 133..156 |
| `impact_wood` | 0.38 | 0.041 / 0.103 / 0.207 | 0.187..0.207 | 0.041..0.046 | 0.16..0.20 | 269..301 |
| `impact_glass` | 0.37 | 0.040 / 0.101 / 0.202 | 0.181..0.206 | 0.026..0.027 | 0.12..0.15 | 4026..4622 |
| `destroy_metal` | 0.5 | 0.060 / 0.150 / 0.300 | 0.233..0.300 | 0.053..0.058 | 0.30..0.34 | 507..610 |
| `destroy_plastic` | 0.5 | 0.068 / 0.170 / 0.339 | 0.262..0.339 | 0.049..0.055 | 0.14..0.16 | 1044..1319 |
| `destroy_rubber` | 0.5 | 0.061 / 0.152 / 0.304 | 0.291..0.317 | 0.070..0.075 | 0.26..0.30 | 173..207 |
| `destroy_wood` | 0.5 | 0.076 / 0.189 / 0.379 | 0.268..0.379 | 0.047..0.052 | 0.20..0.22 | 892..1139 |
| `destroy_glass` | 0.5 | 0.072 / 0.180 / 0.360 | 0.359..0.361 | 0.033..0.052 | 0.46..0.53 | 3924..5999 |

- The level is linear in the strength (half the strength, half the peak) and nothing clips
  (`clipped: 0` in every render). The impact volumes were set so that every impact peaks near
  0.2 at full strength; a destruction is louder (0.23..0.38) and, for glass, three times
  longer than its clink.
- `no_effect_clips_and_three_parts_in_a_frame_stay_under_0_9` renders every variant at
  strength 1 at pitch 0.5 and 2, in the middle of the bench and at its edge: an impact stays
  under 0.3 and a destruction under 0.5 (the loudest alone: 0.379). **Three parts that hit
  the bench in the same frame** (steel, glass and plastic on wood: four sounds, every
  combination of variants) peak at 0.580 at worst, under the 0.9 asked for.
- `golden_render_of_a_drop_scene`: a weight, a marble and a gear dropped on the bench, then
  the marble destroyed; 150 ticks, a frame and 1/60 s of the offline mixer after each. Seven
  bursts are played, 91 of the 150 ticks have sound in them, peak 0.333, rms 0.0299. The hash
  of all the samples (`7990b37440625e2a`) and the digest of the bursts (`3affa51920aa9bef`)
  are the same natively and in wasm.

## API (`effect.*`)

Typed params and results (`rpc.discover {group: "effect"}`); results are declared in
`apps/gravivarg/src/results.rs` and checked by tests/api_results.rs.

| Method | Flags | Params | Result |
|---|---|---|---|
| `effect.emit` | scriptable, not mutating | `{effect, pos: [x, y], layer?, strength? (0..1, 1), dir?, pitch? (0.05..8, 1)}` | `{emitted: true}`: the same whatever the effect is |
| `effect.list` | host | `{}` | `{effects: [{name, doc, file, package, variants, particles}], impact, max_effects, skipped?: [{file, reason}]}` |
| `effect.info` | host | `{name}` | `{name, doc, file, package, sound?, particles, used_by: ["glass.impact"], stats}` |
| `effect.recent` | host | `{limit? (1..256, 32), after?}` | `{bursts: [...], next, missed, waiting, tick}` |
| `effect.stats` | host | `{}` | `{total, refused, effects: {name: counters}, impacts, waiting, recent, pairs, audio: on \| suspended \| absent, max_bursts_per_tick, max_sounds_per_frame}` |
| `effect.define` | control only, no rollback | `{name, sound?, particles?, doc?}` | `{replaced, effect: <effect.info>}` |

- `effect.emit` is the one method a script may call (`gv.call("effect.emit", ...)`): inside a
  tick it queues a burst of that tick, between ticks it goes to the pool. It reads no runtime
  data into its reply, so a script cannot branch on the table. Parameters out of range are
  INVALID_PARAMS with a hint (a name of 0 or more than 64 bytes, a position or direction that
  is no number or beyond ±1e6, a strength outside 0..1, a pitch outside 0.05..8).
- The four readers are `host`: they read runtime data (the table, the pool), so scripts
  cannot call them.
- A burst of `effect.recent`: `{seq, tick, effect, pos, layer, strength, pitch, dir, source:
  impact | destroyed | api | <name>, entity?, other?, known, outcome, sound?, volume?,
  played_pitch?, gain?, voice?}`. `outcome`: `pending` (the next frame decides) | `played` |
  `loading` | `merged` | `capped` | `too_old` | `no_audio` | `inaudible` | `silent` |
  `unknown` | `failed` | `dropped`. Pass `next` as `after` to read on; `missed` counts what
  the list of 256 no longer holds.
- Counters: every emitted burst ends under exactly one of `dropped`, `played`, `loading`,
  `merged`, `capped`, `too_old`, `no_audio`, `inaudible`, `silent`, `unknown`, `failed`
  (those still waiting for a frame excepted); `particles` counts what the recipes would have
  made.
- `effect.define` adds or replaces one effect in the runtime table (file `api`), checked like
  a table file (`unknown synth kind` with the hint of `audio.synths`). It is not state: no
  snapshot or save holds it and the next read of the table drops it. `effect.info` of a name
  the table lacks is NOT_FOUND with `data.similar`.

## Determinism

- **Effects never change the state hash.** The table, the pool and the counters are runtime
  resources; `Burst` is a tick-local event; the systems read components and events and write
  only the pool and the mixer. `the_state_hash_does_not_depend_on_the_table_or_on_audio` runs
  one scripted session (drops, a destroy, a script that emits) with the shipped table, with
  audio that never gets a frame, with a suspended output, without the audio runtime, without
  core's `effects.json` and with an empty table: one hash.
- **A method called between ticks queues nothing a snapshot would miss**
  (`an_emit_between_ticks_queues_nothing_a_snapshot_would_miss`,
  `a_script_emits_inside_a_tick`): "emit, snapshot, step" ends where "restore, step" ends.
- What is *heard* is deterministic too: the bursts of a tick are ranked by strength with ties
  in emission order, variant and jitter come from (tick, place) by integer mixing, the pitch
  of a mass from `libm::powf`, the synths from gv_audio's `dmath`. The counts, strengths and
  render hashes pinned in tests/effect.rs are the same natively and in wasm.
- **What this stage added to the state**: the materials name their effects (`body.Materials`),
  `body.Body` has the field `impact_threshold`, and the collider of every dynamic body with a
  known mass carries its threshold (`physics.Collider`, and with it the bytes of
  `physics.World`). So every golden hash of the workshop changed, and **no behaviour did**.
  The proof: with a temporary hook in `World::state_hash`, every state hash any test of the
  game takes (12 094) and the four documented runs of the game binary were digested before
  and after, in parts: *motion* (`core.Transform2D` + `physics.Velocity`), the collider
  column without `impact_threshold`, and *rest* (everything else except `body.*`,
  `physics.Collider`, `physics.World`). Motion and the colliders are bit-equal in all
  12 098. Rest is bit-equal in 11 763; the 335 others are in seven tests of tests/body.rs and
  tests/body_state.rs whose Luau witness scripts copy `body.Body`, `body.info` and the data
  of the `destroyed` signal into their script variables (script state), so the copies carry
  the three additions. In a run whose test scripts leave `impact_threshold` and the signal's
  `effect` out of what they copy, rest is bit-equal for 328 of the 335 (the other 7 belong to
  three tests that assert on the copied effect name and stop there); in a run with the
  materials naming no effects and the scripts leaving `impact_threshold` out, all 335 are.
  No golden constant lives in those seven tests. tests/kinds.rs keeps comparing every kind with the recording of before stage 1
  (tests/data/kinds_v0.json), now after removing `body.Body` and the collider's
  `impact_threshold` and nothing else.

## Cost

Measured by `tests/perf.rs` (`cargo test -p gravivarg --test perf -- --ignored --nocapture
perf_effect perf_the_thresholds`; test profile: the game's own code unoptimized, dependencies
at opt-level 3; Apple M-series):

| Scene | Tick | `effect.impacts` + `.destroyed` + `.collect` | Share of the tick |
|---|---|---|---|
| rover on the marble pile, 300 ticks (392 bursts) | 0.77..0.78 ms | 0.0046 + 0.0003 + 0.0022 ms | 0.88..0.98 % over two runs of five, medians 0.90 % and 0.96 % |
| 85 ropes on a floor (1021 bodies, asleep) | 1.83..1.85 ms | 0.0012 + 0.0003 + 0.0009 ms | 0.13..0.16 %, medians 0.14 % |

The median share is asserted under 1 %; on the rover scene it is close to it (5 µs for a
burst from the impact to the pool, in unoptimized game code).

**The thresholds cost more than the brief allowed** (3 %): with a threshold on every dynamic
body, `physics.step` takes

| Scene | Without thresholds | With | More (best of 9; medians) | Control (the same side twice) |
|---|---|---|---|---|
| rover on the marble pile, 120 ticks | 0.6016 ms | 0.6366 ms | +5.8 % (+5.3 %) | +0.4 % (+0.6 %) |
| the same, measured again | 0.6106 ms | 0.6373 ms | +4.4 % (+4.9 %) | +0.5 % (-0.5 %) |
| 85 ropes falling, 60 ticks | 2.6952 ms | 2.8084 ms | +4.2 % (+3.5 %) | +0.1 % (+0.2 %) |
| the same, measured again | 2.7134 ms | 2.8468 ms | +4.9 % (+6.0 %) | -1.3 % (-0.1 %) |

The time goes into rapier's walk over the contact pairs that ask for force events, once per
substep (8 in the workshop): two collider lookups and a sum of the pair's impulses for every
touching pair, whether or not anything is over a threshold. An open issue (agent-friction.md
79): the fix belongs in the vendored rapier (keep the pair's threshold with the pair, sum
only when a manifold changed), not in the game.

## Tests (`apps/gravivarg/tests/effect.rs`, natively and in wasm)

- **Rest is silent**: the three scenes above settle, then 600 ticks without a burst or an
  impact. **A drop is heard once**, louder from higher; heavy parts louder and lower.
- **Running machines** within the asserted bounds (rates above, pinned).
- **Destruction**: the material's effect once, in the tick that announces the body, where it
  was; a stated effect wins; one the table lacks plays nothing; `build.delete` is silent.
- **Principles**: an emit between ticks and from a script inside a tick; one state hash with
  the shipped table, an empty one and no audio; a fast-forward of 5 000 ticks (more than
  5 000 bursts, the pool stays small, a restore empties it).
- **Limits**: a tick keeps its 64 strongest; a frame starts each sound once and 12 at most;
  variant and jitter from the tick (pinned).
- **Hostile input**: 20 unusable table files (each left out whole with its reason), an
  overlay package, a bundle; every parameter of every method out of range.
- **Goldens**: the offline render of a drop scene; no effect clips; three parts in a frame.
- `the_impact_rule` feeds synthetic `physics.Impact`s: speed, energy, strength, pitch,
  chatter, mute materials, hands, non-finite values.
- tests/body.rs: `apply_writes_the_impact_threshold`, `every_part_of_the_workshop_reports_hits`.
- Ignored measuring tests (`measure_levels`, `measure_scenes`, `measure_hits`) print the
  tables of this page.

## Known limits

- **A hit that straddles two ticks is weighed short.** `physics.Impact` carries the impulse
  of the tick in which the contact force first crossed the threshold; when the contact starts
  late in a tick, the rest of the hit's impulse comes in the next tick and is not counted.
  Measured (`measure_hits`: a marble, a weight and a wheel let go 1..200 mm above the bench,
  the speed the rule weighs against the speed the part closed at): of 30 hits between 0.11
  and 0.62 m/s, 25 are weighed at 0.92..1.11 of their closing speed (the tick's gravity is in
  the impulse) and 5 at 0.43..0.77 of it, so about one slow hit in six sounds at half its
  strength or less. None is lost and none is heard twice; the ratio does not depend on the
  mass or the material. physics.md ("Impacts": `impulse` is the tick's part of the hit) has
  the cause; a fix needs gv_physics to add the next tick's impulse of the same contact to
  the report (agent-friction.md 80).
- **Hits slower than 0.1 m/s make nothing** (a fall of less than 7 mm in the workshop), by
  `min_speed`: a part put down gently, a gear train at 3 rad/s. Lower `impact.min_speed` in a
  package's table to hear them; rest stays silent because resting contacts are under the
  threshold, not because of this number.
- **A tick over the cap drops bursts.** 86 marbles poured at once land in the same tick: 172
  bursts, 64 kept. A frame then starts one glass and one wood sound for all of them anyway.
- **Many hits of one material in a frame are one sound**, the loudest. A pile of marbles is a
  stream of single clinks (20..33 sounds a second), not a chorus.
- **The threshold is in newtons of one substep**: a project with other `substeps` reads the
  same hit differently (physics.md). The rule itself uses the impulse and does not care, but
  which hits are reported at all does.
- **Masses the body plugin does not know are infinitely heavy**: a dynamic body whose mass
  physics derives from its collider gets no threshold of its own and sounds at pitch 0.5.
- **Tuned by numbers, not by ear.** Levels, lengths and spectra are measured; whether a clank
  sounds like steel is for a listener to say.
- No particles are drawn, no loops or streams exist yet (stage 3).
