# Effects (apps/gravivarg, `effect` plugin)

## Purpose

What is heard and seen when something happens, and what runs. An **effect** is a named
recipe: a sound (one of a few variants), particle recipes and a loop. `effect::emit` puts an
effect at a place with a strength: a **burst**, heard once and seen as its particles. An
**`effect.Stream`** on an entity is an effect that runs for as long as it is on: it emits
bursts of particles at the entity's pose and holds the effect's loop there. Two systems make
the workshop physical with it: a part that hits something and a destroyed body are heard and
seen, each as its material says (`body.Materials`: `effects.impact`, `effects.destroy`).
Stages 2 (sound) and 3 (sight, streams, loops) of [ADR 0009](../adr/0009-core-entities.md) §4.

`apps/gravivarg/src/effect/`: `mod.rs` (the table, bursts, the pool, sounds, impacts, the
API), `particles.rs` (what a burst looks like), `stream.rs` (`effect.Stream`, its emissions
and its loop). Tests, natively and in wasm: `apps/gravivarg/tests/effect.rs` (the rules),
`effect_sound.rs` (what it sounds like, in numbers), `effect_state.rs` (state, bounds, hostile
input), `effect_rules.rs` (the project's rules), `effect_seen.rs` (particles and streams:
state, counts, closed forms, bounds, hostile input) and `effect_loops.rs` (what a stream
sounds like, in numbers); `effect_look.rs` (the golden picture, macOS GPU only); cost in
`tests/perf.rs`. Content: `packages/core/tables/effects.json`.

**Effects are presentation.** Nothing here writes simulation state but the one component that
says a stream is on: the table is runtime data, bursts are tick-local events and a runtime
pool, particles are records in that pool and sprites of a frame, loops are voices of the
mixer. The state hash of a session is the same with the shipped table, with an empty one,
without audio, with a frame after every tick, with none, and with a renderer that draws.

**Nobody who built this could hear it.** Every claim below about a sound is a number: an
offline render (`audio.render_offline`: peak, rms, hash), a counter, a measured length or
spectrum. **What is seen was looked at**: every shipped effect was rendered headless at three
ages, at a weak and a full strength, close and at the workshop's camera, and retuned until it
read as what it is ("Content" says what each looks like).

## Quick start (what an agent sends)

```
call effect.list {}                                   # 27 effects (variants, particles, loop), the impact settings
call effect.info {name: "impact_glass"}               # 3 clink variants, volume 0.37, 1 particle recipe (from 0.25), used_by ["glass.impact"]
call effect.emit {effect: "impact_metal", pos: [0, 0.05], strength: 0.6, dir: [0, 1]}   # {emitted: true}, whatever the name
call build.spawn {kind: "marble", pos: [0, 0.2], layer: 1}
step 120
call effect.recent {limit: 8}                         # impact_glass + impact_wood at the contact, strength about 0.4, particles 2 and 3
call effect.stats {}                                  # emitted / played / merged ..., impacts, particles, streams
call audio.render_offline {seconds: 0.5}              # what was started, in numbers (peak, rms, hash)
call effect.define {name: "ping", sound: {ref: "synth:clink?freq=3200", volume: 0.5}}   # control only

# an effect that runs: a component, switched like any other (from a script too: gv.call("entity.patch", ...))
call entity.spawn {name: "weld", components: {"core.Transform2D": {pos: [0.1, 0.05]}, "physics.DepthLayer": {index: 1},
                   "effect.Stream": {effect: "arc", on: true, rate: 60, dir: [-0.5, 1]}}}
step 30
call effect.streams {}                                # on, emissions 30, loop {state: "paused", would: "held", volume 0.16, pitch 1}
screenshot                                            # the glow, the sparks, the smoke (headless, windowed, web)
call entity.patch {entity: <weld>, component: "effect.Stream", pointer: "/on", value: false}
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
  `data.loading` until then), and it **follows its files**: a table file that changed is read
  again (a hot reload, `assets.reload {path}` or `{force: true}`).
- What `effect.define` added lies **over** the files' table and stays when the packages are
  mounted again (`bundle.new`, `bundle.write`, `assets.reload {}`): an author told to "use
  effect.define" keeps the effect while writing the bundle. It goes when a table file itself
  is read again, with a warning that names what went.

```json
{
  "doc": "for people",
  "impact": { "min_speed": 0.1, "full_energy": 0.006, "pitch_mass": 0.01, "pitch_power": 0.08, "refractory_ticks": 6, "settle_ticks": 30 },
  "effects": {
    "impact_glass": {
      "doc": "Glass hits something: a clink.",
      "sound": { "ref": ["synth:clink?freq=2600&seed=13", "synth:clink?freq=2850&seed=14"], "volume": 0.37, "jitter": 0.05 },
      "particles": [ { "count": 4, "from": 0.25, "life": 0.14, "speed": 0.22, "shape": "puff", "blend": "add", "surface": "slide" } ]
    },
    "motor_hum": {
      "doc": "An electric motor that turns: a hum.",
      "loop": { "ref": "synth:hum?freq=100&harmonics=0.6", "volume": 0.096, "fade_in": 0.08, "fade_out": 0.25 }
    }
  }
}
```

`EffectDef { doc (≤ 400 bytes), sound?, particles: [..8], loop?, soft (0..1, 0) }`, unknown
fields refused. `soft` says how soft the thing is that sounds like this when it is hit: it
takes that share off the `hard` particles of what hits it ("Particles"; wood and plastic 0.5,
rubber 0.8, everything else 0).

| `sound` field | Range (default) | Meaning |
|---|---|---|
| `ref` | one string or a list of 1..8 | `synth:<kind>?k=v` (`audio.synths`) or a sound file of a package (`core:/sfx/hit.ogg`); ≤ 256 bytes each. A burst plays one variant. Stored and read back as the list of canonical keys; a synth parameter out of range or a file no package has makes the file unusable |
| `volume` | 0..4 (1) | linear gain at strength 1: a burst plays at volume × its strength |
| `pitch` | 0.05..8 (1) | playback rate, times the pitch of the burst |
| `jitter` | 0..0.5 (0) | the pitch varies by a factor 1 ± jitter from burst to burst |
| `bus` | sfx \| ui \| music \| master (sfx) | mixer bus |

| particle recipe field | Range (default) | Meaning ("Particles" below) |
|---|---|---|
| `count` | 1..256 (8) | particles at strength 1; a burst makes count × its strength, rounded up |
| `from` | 0..1 (0) | the strength a burst needs for this recipe to take part (0.3: sparks for hard hits only) |
| `life` | 0.01..10 s (0.4) | how long one lives at most (each 0.6..1 of it) |
| `speed` | 0..100 m/s (0.5) | its starting speed at most (each 0.5..1 of it) |
| `spread` | 0..2π rad (2π) | the angle the directions are spread over, around the burst's direction |
| `gravity` | -10..10 (1) | how much of the world's gravity pulls it (0 floats, below 0 rises) |
| `drag` | 0..100 1/s (0) | how fast it loses speed |
| `size: [from, to]` | 0..1 m ([0.002, 0]) | across, over its life (each 0.75..1 of it) |
| `color: [from, to]` | linear rgba; rgb 0..16, a 0..1 (white fading out) | over its life; above 1 glows when added. Whatever it says, a particle fades to nothing over the last fifth of its life |
| `blend` | add \| alpha (alpha) | light (sparks, glows) or paint (dust, chips, smoke) |
| `shape` | spark \| puff \| dot (dot) | gv_render's sprite shapes: a streak with a head, a soft disc, a crisp disc |
| `stretch` | 0..100 (0) | drawn out along its velocity: its length is its speed × this hundredths of a second |
| `surface` | none \| slide (none) | what it does at the surface its burst came from |
| `behind` | bool (false) | drawn half a layer **behind** its layer's plane instead of in front of it: behind the parts of its own layer and in front of the layer behind (what a hit throws out from under a part: dust, sparks) |
| `hard` | bool (false) | a hit on something soft makes fewer of it: it counts with strength × (1 - the `soft` of the impact effect of what was hit) |
| `held` | bool (false) | no particle of a stream's emissions: an `effect.Stream` of the effect that is on **holds** one sprite of it at its place in every frame, at the recipe's first size and colour (a glow). Emitted once (`effect.emit`, a hit) it is a flash that lasts `life` |

`loop: { ref, volume 0..4 (1), pitch 0.05..8 (1), bus (sfx), fade_in 0..10 s (0.03), fade_out
0..10 s (0.08) }`: the one sound an `effect.Stream` of the effect holds while it is on,
played as a loop whatever it is (`synth:arc`, `synth:hum` and `synth:motor` are made to
loop; audio.md). A one-shot burst of such an effect ignores the loop. Everything is checked
when the file is read, like the sound.

`impact` is one settings object for the impact rule below; a file that states it replaces the
settings from that package on, and what it leaves out is the default. Ranges: `min_speed`
0..100 m/s, `full_energy` 1e-9..1e6 J, `pitch_mass` 1e-6..1e6 kg, `pitch_power` 0..2,
`refractory_ticks` 0..600, `settle_ticks` 0..600.

An effect's name is a lower-case letter followed by lower-case letters, digits, `_`, `-` or
`.` (64 bytes at most). Errors of a file's types are serde_json's (`invalid type: string
"NaN", expected f32 at line 1 column 62`): they give the place, not the field.

## Emitting

```rust
effect::emit(app, Emit { effect: "impact_metal", pos, layer, strength, dir, pitch, soft, source }) -> bool
```

- `strength` is kept within 0..1, `pitch` within 0.05..8, `dir` as a unit vector ([0, 0]:
  none), `soft` within 0..1 (how soft what the burst hit is: 0 for everything but a hit; it
  thins the `hard` particle recipes). `source` says who emitted: `Api`, `Impact {entity,
  other}`, `Destroyed(entity)`, `Game(name, entity?)`, and from the stream system
  `Stream(entity)` (an emission) and `Started(entity)` (a stream seen to turn on).
- **Inside a tick** it queues a tick-local event `effect::Burst` (`app.events::<Burst>()`).
  A tick keeps **64** bursts: the emissions of streams give way first (a hit is never dropped
  for them), then the weakest (ties in the order they were emitted); the rest is counted
  `dropped`. A tick without streams is cut as it was in stage 2.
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
| `effect.motion` | Tick 496 | how every awake body moves as the tick begins is remembered (after `physics.sync`, 490, and `build.top_speed`, 495; before `physics.step`, 500): what a slow hit is weighed with |
| `effect.impacts` | PostTick 880 | the tick's `physics.Impact`s become bursts |
| `effect.destroyed` | PostTick 895 | the bodies `body.announce` (890) announced become bursts, before the scripts (900) |
| `effect.streams` | PostTick 920 | every `effect.Stream` that is on emits this tick's bursts at its entity's pose (final: `physics.writeback` 510 and `build.follow` 520 are Tick systems; the scripts, 900, and `body.remove`, 910, ran); one seen to turn on plays its effect's sound |
| `effect.collect` | PostTick, last (after `audio.emitters`; only the clearing of the tick's events follows) | the tick's bursts go to the pool with their tick and their place in it (strongest first), and into the list of the last 256 (`effect.recent`); a burst with particles leaves one record |
| `effect.sounds` | Frame -950 | the sounds of the waiting bursts are started (before `audio.update`, -900) |
| `effect.loops` | Frame -940 | the loops of the streams that are on are held (before `audio.update`, -900) |
| `effect.particles` | Frame -10 | the live particle records, and what the streams that are on hold, become the frame's sprites (before `render.extract`, 0) |
| `effect.forget` | PostRestore | the pool is emptied: waiting bursts, particle records, what was remembered of the streams |

(The orders are stated in one place: the constants `ORDER_*` at the top of `effect/mod.rs`,
`stream.rs` and `particles.rs`, and the table in the module doc of `mod.rs`.)

A frame decides every waiting burst once (`outcome` in `effect.recent`, the counters of
`effect.stats`):

1. A frame hears the bursts of **every tick it may have run**: as many ticks back as
   `sim.set {max_ticks_per_update}` (8 by default; 64 at most). Older ones are `too_old` (a
   fast-forward of 5 000 ticks without a frame plays nothing afterwards and keeps at most
   nine ticks of bursts waiting). Measured: of 24 marble drops all 24 are heard at 30, 20 and
   15 frames a second and at Speed 2, 3 and 4 (when a frame heard two ticks only, 8 to 12
   were silent from 20 frames a second down and from Speed 3 up).
2. An effect the table lacks is `unknown`, one without a sound `silent`; without audio (no
   audio runtime, or its output suspended) the burst is `no_audio`.
3. The variant and the jitter are drawn from **(tick, place in the tick)** by integer mixing,
   never from `core.Rng` (which is state): `volume = recipe volume × strength`, `pitch =
   recipe pitch × burst pitch × (1 + jitter × u)`, u in -1..1. A sound at volume 0 or out of
   the listener's range is `inaudible`.
4. **The same sound is started once in a frame**: the bursts of one effect are one sound, and
   so are bursts of different effects that drew the same sound on the same bus. The loudest
   (volume × the listener's distance gain) wins; among equally loud ones the highest (the two
   bursts of one hit are equally strong: the lighter part is the one heard, whichever was
   spawned first), then the earliest. The others are `merged`.
5. The **12 loudest** are started; the rest is `capped`. **The level budget**: when what a
   frame starts adds up to more than 0.9 (the sum of volume × gain), all of it is started
   quieter by the same factor (0.9 / the sum). A shipped sound peaks at 0.76 of its volume at
   most, so the onsets of one frame stay under the knee of the limiter (0.75).
6. Each is a point play of gv_audio (`gv_audio::play_at`: attenuated and panned by the
   listener): `played`, `loading` (a file that is not loaded yet), `inaudible` or `failed`.

gv_audio learns nothing about effects or materials: it gets a sound key, a place, a volume, a
pitch and a bus. With `--audio=off` the engine still has its offline mixer, so sounds are
started there and `audio.render_offline` renders them (this is how the tests measure); "no
audio" is an engine without the audio plugin or with a suspended output, where everything is
counted and dropped and nothing panics.

A restore (`snapshot.load`, a loaded save or project, a failed atomic batch: the PostRestore
stage), a scene that replaced the world (`scene.load {clear: true}`, `project.new`; the pool
sees it in `gv_assets::scene::SceneLoads`) and a world whose tick went back empty the pool:
the waiting bursts (counted `dropped`, so the counters add up), the recent list, the particle
records (nothing of the world before is drawn), the memory of the chatter rule, of the
bodies' motion and of which streams were on. The counters stay. What a stream that is on
**holds** (its loop, its glow) is not in the pool: it is read from the component in every
frame, so it is there again in the first frame after a restore.

## Particles (what a burst looks like)

Presentation, runtime, never state (`effect/particles.rs`).

- **A tick does nothing per particle.** For a burst whose effect has particle recipes,
  `effect.collect` keeps one **record**: the recipe, the place, the depth layer, the
  direction, the strength, the tick, and a seed from (tick, place in the tick) by integer
  mixing, never `core.Rng`. A burst emitted between ticks leaves its record at once.
- **How many**: for every recipe whose `from` the burst's strength reaches, count × strength,
  rounded up. A `hard` recipe takes the strength × (1 - soft) for both, where soft is the
  `soft` of the impact effect of what the part hit: sparks are for a hard hit on something hard
  (a steel weight on the wooden bench, soft 0.5: none set down from 2 cm at strength 0.37, 3 at
  0.73, 4 at full strength; on steel 3, 6 and 7). A `held` recipe is left out of the emissions
  of a stream (below). Counted when the burst is kept (`particles` of a burst in
  `effect.recent`, of an effect and in total in `effect.stats`), so the counts are the same
  with and without frames, with and without a GPU, natively and in wasm. The hits of a scene
  that settles ("Impacts") make none.
- **A frame draws.** `effect.particles` (Frame -10, before `render.extract`) turns the live
  records into sprites for gv_render (feeder `effect` in `render.stats`; render.md,
  "Sprites"). Every particle is a closed form of its record and its age:
  - **its start** from a hash of (seed, recipe, index): a direction within `spread` around
    the burst's direction (a burst without one counts as pointing up), 0.5..1 of `speed`,
    0.6..1 of `life`, 0.75..1 of `size`;
  - **its place** from the solution of dv/dt = g - k v, with k = `drag` and g = the world's
    gravity × `gravity`. With x = k t: p = v0 t (1 - e^-x)/x + g t² (x - 1 + e^-x)/x² and
    v = v0 e^-x + g t (1 - e^-x)/x; without drag that is the parabola v0 t + g t²/2, which
    the quotients tend to (summed as series under x = 0.001). Computed in f64 with
    `libm::exp`, sines and cosines from `libm`: the same bits natively and in wasm;
  - **its size and colour** run from `from` to `to` over its life, and whatever the colours
    say its alpha falls to nothing over the last fifth of its life: nothing pops out;
  - **`stretch`** draws it out along its velocity: its length is its speed × stretch
    hundredths of a second, never less than its size and never more than the way it has
    come (its tail does not reach back behind the place it started from). The particle is
    the head. A `spark` becomes a streak; a `dot` a chip or a splinter that flies end on;
  - **its depth**: the plane of the burst's depth layer plus 4 mm towards the camera (half
    the spacing of the layers). The parts are 7 mm deep about their layer's plane, so a
    particle shows in front of the parts of its own layer (+3.5 mm) and behind the parts of
    the next nearer layer (their backs are at +4.5 mm). A `behind` recipe is 4 mm on the
    other side of the plane: behind the parts of its own layer (their backs are at -3.5 mm),
    in front of the next layer back (faces at -4.5 mm; the workshop's pegboard at -6 mm).
    What a hit throws out from under a part is `behind` (the dust of wood, the sparks of
    metal): it comes out beside the part and does not lie on its face. A sprite is tested
    against the scene at the depth of that plane, not of its own tilted card (render.md), so
    a puff next to a part's face is whole at any camera.
- **The clock is the picture's**: the world's tick and the alpha `render.extract` draws the
  parts at (1 while paused). A burst of tick T is at age 0 when the picture shows the world
  as T left it. So a **paused world is a frozen picture**; stepped by an agent, **the same
  tick gives the same sprites** (two engines that ran the same session take the same
  screenshot: the golden picture is compared with 0 pixels of difference between two runs);
  and a spark appears in the frame in which the interpolated part visibly reaches the
  surface, not a frame before it.
- **The surface** (`surface: slide`, for what a hit throws): the plane through the burst's
  place, across its direction. A particle starts on the open side (a start into the surface
  is mirrored) and never shows beyond it: one that gravity brings back to the plane stays
  on it and goes on along it, and a streak's tail is cut at the plane. All of it in closed
  form (the flight is linear, so its parts across and along the plane do not depend on each
  other). `none` (the default) has no such plane: smoke, the pieces of a destroyed body. A
  burst without a direction has no surface either.
- **Bounds.** The pool keeps **512 records of the bursts of streams and 512 of all other
  bursts**; in each half the oldest gives way to a new one (counted `records_dropped`). Two
  halves, because streams fill theirs (an arc at 60 a second has 79 records alive, seven
  arcs fill it) and must not take the sparks of a hit, nor a flood of hits the arc. A frame
  draws **4 096 sprites** at most. What the streams hold comes out of that first. When more
  particles are alive than the rest, every recipe of every record draws at most `cap` of
  the particles it made: the largest number that keeps the frame within the budget, with
  what is left of the budget given, one each, to recipes spread evenly over those that have
  more. So the recipes with the most particles give way first, and one of a single particle
  (a puff of smoke, a flash) is drawn as long as there are no more recipes alive than the
  budget (`thinned` counts what was left out). A recipe draws the same ones of its
  particles for as long as they live, so nothing pops in when another dies, and a thinned
  frame draws the budget less those whose own life is over (measured: 4 017 of 4 096 with
  eight arcs and 160 shattered marbles, 3 240 left out). A record is let go at the tick
  after which no frame can draw any of it.
- **A fast-forward does no particle work** and leaves only the records that are alive:
  10 000 ticks with two arcs at 60 a second and a stream of glass shatters at 6 a second
  make 21 000 records and 141 000 particles on the counters and end with 163 or 164 records
  (the arcs' last 79 ticks, the shatters' last 55) and nothing drawn. Without a renderer
  (nogpu) no frame computes anything per particle (`frames: 0`, `drawn: 0`).
- **A restore or a replaced world** clears the records with the pool. (What a stream holds
  is no record: "Streams".)
- Particles collide with nothing but the plane of their own burst ("Known limits").

## Streams (`effect.Stream`: an effect that runs)

`effect.Stream` is a component, and **the only state of this plugin** (`effect/stream.rs`):

```json
{ "effect": "arc", "on": true, "strength": 1, "pitch": 1, "rate": 60, "offset": [0, 0], "dir": [0, 1],
  "drive": { "component": "physics.Velocity", "pointer": "/angvel", "scale": 0.1, "pitch": [0.6, 1.6], "volume": [0.4, 1] } }
```

| Field | Range (default) | Meaning |
|---|---|---|
| `effect` | a name, 1..64 bytes | the effect (`effect.list`); one the table lacks does nothing and is counted |
| `on` | bool (false) | it runs |
| `strength` | 0..1 (1) | scales the particles of an emission and the volume of the loop |
| `pitch` | 0.05..8 (1) | pitch factor of its loop and of its start sound |
| `rate` | 0..60 a second (0) | emissions; 0: none (its loop sounds and its glow is held all the same) |
| `offset` | [x, y] m in the entity's frame, each ±100 ([0, 0]) | where it emits and sounds |
| `dir` | [x, y] in the entity's frame ([0, 1]) | the direction of its emissions; turns with the entity, kept as a unit vector ([0, 0]: none) |
| `drive` | optional | what moves its loop: `component` (1..128 bytes), `pointer` (a JSON pointer, ≤ 256 bytes), `scale` (±1e9, 1), `pitch: [at 0, at 1]` (0.05..8 each, [1, 1]), `volume: [at 0, at 1]` (0..4 each, [1, 1]) |

Every range is enforced when the component is read (`entity.spawn` / `entity.set` /
`entity.patch`, scene files, kind files, snapshots): a value out of range, a NaN, a wrong
type or an unknown field is INVALID_PARAMS with the rule and a hint (`effect.Stream:
strength must be 0..=1, got 2e0`), a scene with such a stream does not load, a kind with one
is left out of the catalog with the reason. **There is no method that switches a stream**:
`entity.patch {entity, component: "effect.Stream", pointer: "/on", value: true}` (or
`entity.set`) is the way, from a script too (`gv.call("entity.patch", {...})`).

**Emissions** (`effect.streams`, PostTick 920). For every stream that is on, in tick t:

```
n = floor((t + 1) × rate × dt + phase) - floor(t × rate × dt + phase)      in f64, at most 4 a tick
```

with the phase (0..1) from the entity by integer mixing, so two streams of one rate are not
in step. **There is no accumulator and the system never writes the component**: a machine
with running streams writes no state (the version of the component's store does not move in
600 ticks). Each emission is a burst (source: the stream's entity) at the entity's pose with
`offset`, with `dir` turned with the entity, on its depth layer, at the stream's strength.
**An emission makes particles only**, and none of the effect's `held` recipes: what a stream
sounds like is its loop, what it glows like is held (below). Emissions share
the tick's 64 bursts with everything else and give way first; they are **not listed** in
`effect.recent` (twenty running streams would drown the hits there) but counted: `streamed`
per effect, `emissions` per stream in `effect.streams`. A stream without a
`core.Transform2D` is nowhere and emits nothing.

**The start sound.** The effect's `sound` is played once when a stream is **seen to turn
on**: it is on in this tick and was not on in the tick before. "Seen" is a memory of the
pool (which streams were on when the last tick looked), never state. After a restore
(`snapshot.load`, a loaded save, a failed atomic batch) or a scene that replaced the world,
the streams that are on in the world that came **were not seen to turn on**: the pool is
primed with them, so nothing is heard twice or out of nowhere (their loops are heard again:
they are derived from state). A stream switched off and on again plays it again; an entity
spawned with a stream that is on, or one that comes on in a scene loaded into the world
without `clear`, is new there and plays it. The start is a burst like any other (listed in
`effect.recent` with source `stream_start`, no particles of its own: the emissions make
them).

**What it holds to look at** (`effect.particles`, Frame -10). For every stream that is on,
every `held` recipe of its effect is one sprite (count × the stream's strength of them) at
the stream's place, at the recipe's first size and colour, on the stream's depth layer:

- **In every frame, from the component**: nothing of it is kept anywhere. It is there in the
  first frame that sees the stream on (before any tick) and gone in the first after it is
  off; it is the same in every frame, paused or running, at any `rate` (measured: the arc's
  halo is the same two sprites with the same alpha in 60 paused pictures and 240 frames at
  four phases of a tick, at rates 60, 20, 1 and 0; as particles renewed by the emissions it
  flickered by a factor of two between frames and was a strobe under 30 a second: lit in 80
  of 120 pictures at 20 a second, in 4 at 1).
- **On the part between ticks too**: the place is the pose `render.extract` draws the entity
  at (`gv_render::extract::drawn_pose` at the picture's alpha), not its pose at the end of
  a tick. On a weight that glides at 0.3 m/s (5 mm a tick) the glow is 0.00 mm off in
  every frame (as particles it trailed by up to 5 mm and jumped forward at every tick).
- **After a restore** it is there with the loop (both are derived from state); the sparks
  and the smoke of before are gone with the pool.
- It is counted in `effect.stats.particles.held` (of `drawn`) and comes out of the frame's
  4 096 first. A stream without a `core.Transform2D` holds nothing.

**The loop** (`effect.loops`, Frame -940). Every frame holds, through gv_audio's held loops
(audio.md; the key is made from the entity), the loop of every stream that is on and whose
effect has one, at the entity's place with `offset`:

```
volume = loop volume × strength × the drive's volume × the budget's factor
pitch  = loop pitch × the stream's pitch × the drive's pitch
```

- It is **derived from state in every frame**: a restore, a skipped frame, a scene load or a
  despawned entity needs no bookkeeping. gv_audio starts the voice, fades it in over the
  loop's `fade_in`, follows the place, the volume and the pitch, and fades it out over
  `fade_out` when a frame no longer holds it.
- **While the simulation is paused no loop is held**: the loops fade out and come back when
  it runs (an engine that is stepped while paused holds none; `effect.streams` says `state:
  paused` and `would: held`, so an agent can check without ears).
- **The cap**: gv_audio gives 16 held loops a voice, the loudest; the others are `capped`.
- **The level budget**: when the 16 loudest ask for more than **0.75** together (the sum of
  volume × the listener's gain), every loop is held quieter by the same factor (0.75 / the
  sum; `asked` and `budget` in `effect.streams`). Loops of one sound that start in one frame
  are in phase and add up like one louder loop; without the budget twenty streams flattened
  the limiter (peak 1.000). What asks for less is left as it is: one arc (0.16), four
  (0.64); a fifth makes every one of them be held at 0.15.
- **`drive`**: level = clamp(|the number at `pointer` in this entity's component `component`| ×
  |scale|, 0, 1); the pitch and volume factors are the linear mix of their two ends at that
  level. It is read **only here, in a frame, never in a tick**, for the **32 loudest loops in
  earshot** (before their drives; twice the voices, so that the mixer chooses among them by
  what they sound like driven). The number is read with `World::get_json_at`: only what the
  pointer passes through is written out, so a drive costs the same whatever else the component
  holds ("Cost"). An unknown component, one the entity does not have, a pointer that leads
  nowhere or to something that is not a number: level 0, counted (`drive_faults`), **one
  warning** per (component, pointer) in the log, and the reason in `effect.streams`
  (`drive.fault`).
- **The glow follows the drive** (stage 6 C): the opacity of a stream's held sprites (its
  effect's `held` recipes) is multiplied by the drive's volume factor at its level (0..4, 1
  without a drive; `drive.glow` in `effect.streams`), read in the frame that draws them. A lamp
  (`lamp_glow`, silent, driven by its `power.Load /volts`, scale 1/9, volume [0, 1]) glows full
  at 9 V, dims as its battery runs down, faintly as a hand-turned generator lights it, and not at
  all dark: the same number that makes a loop louder makes a glow brighter. Streams without a
  drive, and drives with volume [1, 1], draw as before.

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
pitch = (pitch_mass / mass) ^ pitch_power, within 0.88..1.14  10 g sounds at pitch 1; power 0.08 (libm::powf)
```

- It is judged by the **impulse** of the impact, not its force (the force reads `substeps`
  times higher with more substeps; the workshop runs 8).
- **The whole hit is weighed, whichever tick it lands in.** A slow hit takes two physics
  steps (braked in one, stopped in the next) and `physics.Impact` carries the impulse from
  the step whose force passed the threshold to the end of the tick. I is that plus the two
  parts it can lack: what the next tick will take (the speed the two still close at where
  they touch, times the mass the contact feels) and what the step before took (under the
  threshold, so at most threshold × the length of a step; added when the two closed faster
  as this tick or the one before began than the impulse so far accounts for: the memory of
  `effect.motion`). Measured (`slow_hits_are_weighed_whole_whichever_tick_they_land_in`): 90
  hits of a marble, a weight and a wheel between 0.11 and 0.62 m/s are weighed at 0.93..1.11
  of the speed they closed at (before: 15 of the 90 at 0.43..0.77).
- **The mass moves the pitch a little, the material says what it is.** The band 0.88..1.14
  (a third of an octave, reached at 50 g and at 2 g) is narrower than the materials are
  apart, so two parts of different materials are told apart whatever they weigh ("Told
  apart" below). What has no known mass (the bench) sounds at 0.88.
- **Each of the two entities** emits the `impact` effect of its material at the contact point,
  on its own layer, pitched by **its own** mass, with the `soft` of the **other's** impact
  effect. What has no depth layer of its own (the bench, a wall) throws its half on the layer
  of the part that hit it: a hit is in one place, and the dust of the bench is not left behind
  on layer 0 under a part that fell in front. Both have the strength of the hit and one
  direction, **the way the hit throws things**: along the normal, out of the heavier of the two
  towards the lighter (what has no known mass, the bench, is the heaviest; between equals from
  a to b). So the glints of a marble and the dust of the bench both fly up, out of the bench.
  (Stage 2 gave each burst its own way along the normal; nothing read the direction then.) An
  entity without a `body.Body` is made of the default material; a hand emits nothing of its
  own; a material that names no `impact` effect is mute.
- **Chatter.** A pair that made a burst fewer than `refractory_ticks` (6) ticks ago makes
  another only when it hits at least twice as strong.
- **A loaded scene settles in silence.** The hits of the `settle_ticks` (30) ticks after the
  control plane loaded a scene between ticks (the start scene, `scene.load`, `project.new`)
  are listed and counted as `settling` and no frame plays them: the workshop's start is 34
  bursts in ticks 4..21 (38 before stage 7 changed its kit). Only hits are muted: `effect.emit` and a destroyed body are heard in
  those ticks too. A restore starts no such window and ends a running one: it puts back a
  world as it was, and a part the player lets go right after it must be heard. The setting
  is no state (the hashes with 0 and with 30 are the same).
- Counters (`effect.stats.impacts`): `seen`, `soft` (too slow, or neither has a mass),
  `chatter`, `mute`, `heard`.

**Measured** (tests/effect.rs; the same numbers natively and in wasm, pinned as goldens):

| Scene | Until everything sleeps | Bursts while settling | After that |
|---|---|---|---|
| the workshop's start (the kits fall into place) | 95 ticks | 38 (19 impacts heard, 4 chatter), all in ticks 4..21, all `settling` | 600 ticks: none, and no impact reported |
| a rover put down with its motors off | 46 ticks | 4 (2 impacts) | none |
| a stack of ten weights | 38 ticks | 8 (4 impacts) | none |

| A marble let go above the bench (origin at 0.04 m + h) | h = 0.02 | 0.05 | 0.1 | 0.15 | 0.2 m |
|---|---|---|---|---|---|
| strength of its one hit (glass + wood, two bursts) | 0.219 | 0.274 | 0.351 | 0.406 | 0.461 |

It is heard once: the bounce is too slow to be heard again. From 0.1 m a steel weight (40 g)
hits more than twice as strong as a screw (2 g) and sounds at pitch 0.90 against 1.14; a
gear_12 (3.2 g) at 1.10 against 0.93 for a gear_32 (26.5 g). Every loose kind of the catalog
dropped from 0.02 to 0.2 m is one burst a body, 1.00..1.03 of the strength the rule gives
its energy (tests/effect_sound.rs).

| A part set down at one speed, 100 times at every phase of a tick | Heard | Weighed / closing speed, least | Loudest to quietest |
|---|---|---|---|
| marble at 0.13 m/s | 99 (1 never reported, closing at 0.135 m/s) | 0.88 | 1.9 dB |
| marble at 0.16 m/s | 100 | 0.90 | 1.6 dB |
| marble at 0.2 / 0.25 / 0.3 m/s | 100 each | 0.92 / 0.93 / 1.00 | 1.3 / 1.1 / 0.4 dB |
| weight at 0.2 m/s | 100 | 0.92 | 1.3 dB |

(The closing speeds within a row differ by a factor of up to 1.2, 1.6 dB, by themselves.
Before the whole-hit rule the rows were 4 to 9 dB wide and 17 of the 600 hits were lost.)

| Running machine | Bursts per second | Sounds started per second |
|---|---|---|
| gear train (12 : 20 teeth), motor at 3 rad/s | 0..2 (one faint tick now and then, strength 0.07) | 0..1 |
| gear train, motor at 10 rad/s | 14..20 (strengths 0.05..0.31, mean 0.12) | 7..10 |
| rover driving on the bench | 0 | 0 |
| rover ploughing through a pile of 86 marbles | 86..164 | 20..41 |

Measured over 20 seconds each (tests/effect_sound.rs; the first second of the 6-second runs
pinned in tests/effect.rs has the two bursts of the start). Asserted bounds: a gear train at
most 40 bursts and 20 sounds a second, the rover on the bench at most 12, through the marbles
10..200 bursts and at most 60 sounds a second. A meshing gear train at 3 rad/s is all but
silent because its teeth close slower than 0.1 m/s; whether a slow mechanism should tick is a
tuning question for someone who can listen.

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
| pom | `impact_plastic` (thud, short) | `destroy_plastic` (snap, short and high) |
| rubber | `impact_rubber` (thud, low) | `destroy_rubber` (snap, low) |
| wood | `impact_wood` (thud) | `destroy_wood` (snap) |
| glass | `impact_glass` (clink) | `destroy_glass` (shatter) |

Every one of these has three variants (seeds and a few percent of frequency apart) and a
jitter of 0.04..0.07. Three more effects run (`effect.Stream`) and have a loop instead of a
sound: `arc`, `motor_hum` and `screw_drive` (the screwdriver at work, stage 7's review: a dry
ratchet tick of its blade in the head and now and then a fleck of steel at its tip).

Seven more are what a **connector that breaks** plays (`joint.Stress`,
[joint.md](joint.md#stress-a-connector-carries-a-load-and-breaks-jointstress)): the effect its
Stress names, else `break_<kind>`, else `break`. All but the dock's are the `snap` synth (a
crack of noise over a short ringing body), three variants each:

| A break of | Effect | What it is |
|---|---|---|
| a weld | `break_weld` | a hard crack (700 Hz, three quarters of it crack), sparks from the seam and flakes of the bead |
| a screw | `break_screw` | a short, high tick (1150 Hz) and chips of its head |
| a bolt | `break_bolt` | a heavier, longer crack (350 Hz) and larger chips |
| a hinge | `break_hinge` | a round pop (440 Hz, little crack), and the clip that held the part jumps off the pin |
| a spring | `break_spring` | a twang that rings on (660 Hz, 0.1 s decay) and a glint of wire |
| a dock (a plug pulled or asked out of its socket, [dock.md](dock.md)) | `break_dock` | a dull pop, not a snap (the `thud` synth at 850 to 960 Hz, 14 ms), and a few blue-white glints: nothing broke |
| a slide, a kind without its own | `break` | a dry snap (620 Hz) and a few chips |

Two more are what a **connector that bends** plays
([joint.md](joint.md#bending-a-weld-sags-before-it-snaps)): `bend_<kind>`, else `bend`, once
when the bend starts and again for every 0.05 rad it bends on, at strength 0.5 (it creeps)
to 1 (the full `bend_rate`). Both are the `thud` synth, short enough to be a tick: one is a
tick, twenty a second (a weld that sags at 1 rad/s) are a creak. Three variants each:

| A bend of | Effect | What it is |
|---|---|---|
| a weld | `bend_weld` | a low tick of strained metal (238 to 285 Hz, 0.05 s) and a flake of scale off the bead |
| a screw, a bolt | `bend` | a dry tick, an octave higher (455 to 510 Hz, 0.04 s); nothing to see |

One more is what a **plug docking** plays (`dock`, at the socket, strength 0.8,
[dock.md](dock.md)): a short bright click (the `clink` synth at 1760 to 1960 Hz, 16 to 20 ms;
its centroid near 3 kHz) and three small blue-white glints for a tenth of a second. At 0.8 it
peaks at 0.13, under every hit (0.19..0.21): a plug seated is heard, not over the bench.

Two are what **power** plays ([power.md](power.md)): `switch` when a switch flips (at the
switch: strength 0.8 at pitch 1 closing, 0.6 at pitch 0.85 opening): a dry click, the `click`
synth at 2200 to 2450 Hz with noise, 22 to 27 ms, its centroid near 6.3 to 7.4 kHz, nothing to
see; at 0.8 it peaks at 0.13, as a dock does. And `power_spark` when a plug comes out of a port
while its wire carried more than 0.02 A (at the plug, strength with the current: 0.2 up to 1
at 1 A): a crack (the `snap` synth at 1400 to 1620 Hz, 46 to 52 ms, centroid near 4.4 kHz) and
seven blue-white sparks. Measured by numbers only (below); not judged by ear or on a render of
their own.

**What each looks like.** Parts are centimetres across, particles are millimetres and live
tenths of a second; the workshop's gravity (0.981 m/s²) pulls a free particle 5 mm in 0.1 s.
Judged on headless renders: every effect at three ages (3, 14 and 36 ticks for what breaks;
2, 6 and 14 for hits) at strength 0.5 and 1, with a part filling a third of the picture and
at the workshop's own camera; and six kinds of parts thrown at the bench at 1.6 and at
0.4 m/s, 2, 5, 9 and 16 ticks after they hit, at the workshop's camera and close
(`look_at_every_effect` and `look_at_hits` of tests/effect_look.rs). Particles at strength
0.1 / 0.5 / 1 are the sums over the recipes (`the_shipped_effects_show_nothing_at_a_tap`
pins them); a `hard` recipe on something soft makes fewer. The six break effects were looked
at as they happen: a rod falling off its weld, a rod leaving its hinge, a rod sheared off a
screw and a bolt, a block let go by a spring and by a slide, each 3, 10 and 24 (or 30) ticks
after the break, close to the board and at the workshop's camera; `look_at_every_effect`
renders them at 3, 10 and 24 ticks at strength 0.7 and 1, as a break emits them.

| Effect | Particles at 0.1 / 0.5 / 1 | Recipes | As it looks |
|---|---|---|---|
| `impact_metal` | 0 / 4 / 7 (on wood: 0 / 0 / 4) | 7 sparks from strength 0.3, `hard`, `behind`: additive, orange-white (5, 2.6, 0.7 cooling to 2.5, 0.5, 0.05), 2.2 mm, 0.25 s, 0.55 m/s, drag 6, stretched, `slide` | a fan of yellow-orange streaks that comes out from behind the part on both sides of it and goes up, each about a centimetre long; two ticks later a few small ones up to 4 cm out; gone in a quarter of a second. At the workshop's camera a thrown weight shows four or five of them above the bench, a weight that is set down none |
| `impact_metal_bright` | 0 / 4 / 8 (on wood: 0 / 0 / 4) | 8 sparks from 0.3, `hard`, `behind`, yellower and whiter (6, 4.2, 1.8), 0.23 s, 0.58 m/s | the same fan, whiter and a little wider; told from steel by colour |
| `impact_wood` (`soft` 0.5) | 0 / 3 / 6 | 6 puffs from 0.2, `behind`: tan (0.78, 0.68, 0.52), alpha 0.5 fading out, growing from 8 to 26 mm, 0.6 s, 0.25 m/s over 3 rad, drag 5, falling a little, `slide` | pale puffs that come out from under the part on both sides of it, spread along the bench and rise to a centimetre and a half, a thin haze after a quarter of a second. Every kind that is thrown or dropped shows it beside its foot, at 0.4 m/s too; none of it lies on the part's face |
| `impact_glass` | 0 / 2 / 4 | 4 additive glints from 0.25: blue-white, 2.8 mm shrinking, 0.14 s, 0.22 m/s, `slide` | two to four tiny white glints at the contact for a few frames; a marble that falls 7 cm or more shows them |
| `impact_plastic` (`soft` 0.5) | 0 / 1 / 2 | 2 cream dots from 0.3, 1.6 mm, 0.3 s | next to nothing: one or two cream specks at the gear's foot |
| `impact_rubber` (`soft` 0.8) | 0 / 2 / 3 | 3 grey dots from 0.5 (0.26 grey, lighter than the wheel), 2.4 mm, 0.3 s, 0.25 m/s | two or three grey crumbs that fly off in front of the wheel and show on its black face; over a light part they are hard to see |
| `destroy_glass` | 5 / 21 / 41 | a glint (one additive puff, 2 to 4 cm, 0.1 s, faint); 20 bright shards (additive sparks, blue-white, 2.2 mm, stretched); 20 pale-blue pieces (alpha dots, 2.6 mm, stretched); both 0.9 s, 0.28 m/s, drag 2.5, falling | a short pale glow, then white streaks and pale-blue pieces flying out all round and falling; scattered specks at a quarter of a second, gone from a close view after 0.6 s |
| `destroy_wood` | 3 / 12 / 24 | 8 dust puffs (tan, 12 to 40 mm, nearly weightless, 0.9 s); 16 splinters (brown dots stretched 2.5, 1.6 mm, 0.38 m/s, falling) | a tan cloud that hangs where the block was and thins to a haze, thin tan splinters flying out of it end on and falling; one to three splinters left after 0.6 s |
| `destroy_metal` | 3 / 12 / 24 | 10 dark chips (grey-black dots, 3.2 mm, 0.9 s, 0.3 m/s, falling); 14 sparks (as an impact's, 0.3 s, 0.5 m/s) | orange-yellow streaks radiating for a moment with dark chips among them; then only the chips, falling |
| `destroy_plastic` | 2 / 7 / 14 | 14 cream chips (dots stretched 1.5, 3 mm, 0.9 s, 0.34 m/s, falling) | cream capsule-shaped chips flying out and falling; two or three left at a quarter of a second |
| `destroy_rubber` | 2 / 7 / 14 | 14 black crumbs (round dots, 3 mm, 0.9 s, 0.3 m/s, falling) | black round crumbs that spread and fall |
| `arc` (a stream at 60 a second) | held: 3 sprites; an emission: 2 / 2 / 3 (emitted once: 5 / 5 / 6) | `held`: a halo in two layers (a blue alpha puff of 28 mm at 0.35 under a blue additive one at 0.3) and a core (additive puff, 8 mm, white-blue 2, 2.6, 4). An emission: 2 sparks (additive, cream to orange, 1.4 mm, 0.25 s, 0.4 m/s, within 1.3 rad of the stream's direction, falling); 1 smoke puff (grey, alpha 0.12, 8 to 35 mm, 1.3 s, rising) | a white core with a soft edge, about 8 mm across, in a round blue halo of nearly 3 cm that stays blue over wood and over the light board and is whole on the face of the part it burns on; the same in every frame and at the same place on a part that moves; thin cream-to-orange sparks spraying along the direction to about 3 cm and arcing down; a pale column of smoke that rises above it and thins |
| `motor_hum` | 0 | none | nothing: a hum is heard, not seen |
| `screw_drive` (a stream at 20 a second) | 1 / 1 / 1 | 1 fleck (alpha dot, grey 0.8 darkening to 0.55, 0.9 by 0.6 mm, 0.3 s, 0.06 m/s within 2 rad of the stream's direction, drag 3, falling) | looked at close (9 cm from the board) while a screwdriver drives a screw through two rods: one to three small pale-grey dots at the blade and under it, falling a centimetre and gone, all the time it turns; at the workshop's camera a dot of a pixel or two, and its ratchet is what tells that it works |
| `lamp_glow` (a stream, silent, driven) | held: 3 sprites | a warm halo (an alpha puff of 50 mm at 0.22, an additive one of 34 mm at 0.45) and a hot core (additive, 12 mm, 3, 2.5, 1.4), each times the drive's glow | on the lamp's bulb, a cream-white core in a soft orange halo about two bulbs across; at a third of its volts a faint warm blush; dark, nothing |
| `break_weld` | 3 / 9 / 18 (a break plays at 0.7 to 1: 13 to 18) | 14 sparks (additive, as an impact's: orange-white cooling, 1.8 mm, 0.32 s, 0.6 m/s all round, drag 5, stretched 2.5); 4 flakes of the bead (near-black alpha dots, 2.4 mm, 0.7 s, 0.18 m/s, falling) | yellow-white to orange streaks radiating from the seam, each under a centimetre, for a third of a second; a few small dark flakes that stay near the seam and fall with the part |
| `break_screw` | 1 / 4 / 7 | 7 chips (dark grey alpha dots, 2 mm, 0.7 s, 0.22 m/s, falling) | five to seven small dark specks that spread a centimetre round the head and fall |
| `break_bolt` | 1 / 5 / 9 | 9 larger chips (3 mm, 0.8 s) | the same, larger: dark round chips between the two rods, two or three of them falling under the lower one after a sixth of a second |
| `break_hinge` | 2 / 3 / 5 | the clip: 1 brass dot (4 mm, stretched 2, 1 s, 0.3 m/s within half a radian of up, no drag, falling); 4 tan specks (1.6 mm, 0.5 s) | **the pin stays where it is**; one brass piece jumps straight up off it (two holes of the board up after a sixth of a second) and falls back, while the part drops away under the pin; the specks are next to nothing |
| `break_spring` | 1 / 4 / 8 | 8 glints (additive sparks, blue-white, 1.4 mm, 0.4 s, 0.45 m/s, drag 4, stretched 3) | thin blue-white streaks from the end that let go, gone in under half a second; told from a weld's sparks by colour |
| `break` | 1 / 3 / 6 | 6 chips (as a screw's, 2.4 mm) | a few dark specks at the point |
| `break_dock` | 1 / 2 / 4 | 4 glints (additive sparks, blue-white, 2 mm shrinking, 0.18 s, 0.12 m/s, drag 5, stretched 2) | not judged on a render of its own: from the recipe, a few short pale streaks at the socket, gone in a fifth of a second |
| `dock` | 1 / 2 / 3 | 3 glints (additive puffs, blue-white, 2.4 mm shrinking, 0.12 s, 0.05 m/s, drag 6) | not judged on a render of its own: from the recipe, a small pale flash at the socket for seven frames |
| `switch` | 0 | none | nothing: a click is heard, not seen |
| `power_spark` | 1 / 4 / 7 | 7 sparks (additive, blue-white 1.8, 2.0, 2.6 cooling to 0.5, 0.7, 1.4, 1.4 mm shrinking, 0.22 s, 0.25 m/s all round, drag 3, falling a little, stretched 2.5) | not judged on a render of its own: from the recipe, a small burst of short blue-white streaks at the plug, gone in a quarter of a second |
| `bend_weld` | 1 / 1 / 2 (a creak plays at 0.5 to 1: 1 or 2) | 2 flakes of scale (near-black alpha dots, 1.6 mm, 0.6 s, 0.1 m/s all round, drag 2, falling) | looked at in the workshop, a rod sagging on its weld at the workshop's camera and close: single dark specks that leave the bead and fall under the seam, a thin trail of them while the weld gives (a creak every third tick at 1 rad/s) and none once it holds. They say where the joint is giving; on the dark post they are hard to see, under the rod they show |
| `bend` | 0 | none | nothing: a screw that turns in its hole is seen to turn |

A tap shows nothing: at strength 0.1 no impact effect makes a particle (the lowest `from` is
0.2, the dust of wood), and a marble let go from 2 cm (strength 0.22) raises two puffs of
dust and no glint. What can be seen by dropping, by the rule of "Impacts" in the workshop's
gravity: a fall from the top of the board ends at about 0.77 m/s, strength 0.42 for a
plastic gear, which shows one speck (from 0.3). A marble shows its glints (from 0.25) from
0.37 m/s on, a fall of 7 cm; a wheel (30 g) its crumbs (from 0.5) from 0.32 m/s, a fall of
5 cm. (Before, the specks were from 0.7 and the crumbs from 0.8: no fall on the board
showed them.)

**The loops**, each alone at the listener, strength 1, pitch 1, offline (48 kHz);
`cargo test -p gravivarg --test effect_loops measure_ -- --ignored --nocapture` prints them,
`a_loop_is_heard_within_its_fade_in_and_silent_after_its_fade_out` holds the levels:

| Effect | Loop | Volume | Peak | Rms | Strongest line | Rises over | Then within | Silent after |
|---|---|---|---|---|---|---|---|---|
| `arc` | `synth:arc` (3 s: buzz, hiss, crackle) | 0.16 | 0.066..0.068 | 0.0157 | 100 Hz (centroid 1678 Hz) | 0.03 s (0.19, 0.50, 0.87 of its level by 10 ms steps) | 0.99..1.01 of its level by tenth of a second | 0.12 s, to the sample |
| `motor_hum` | `synth:hum?freq=100&harmonics=0.6` (2 s, beats once a loop) | 0.096 | 0.031 | 0.0151 | 100 Hz | 0.08 s (0.06 to 0.82) | 0.87..1.11 (the beat of the hum) | 0.25 s, to the sample |
| `screw_drive` | `synth:ratchet?clicks=6&rate=12&freq=3400&decay=0.004&jitter=0.15&gain=0.6&seed=7` (0.54 s: six clicks, a longer gap) | 0.18 | 0.089 | 0.0071 | 3422 Hz (centroid 6251 Hz) | 0.02 s (its first click in the first frame) | 0.997 of its level in every loop; 11 clicks a second | 0.06 s, to the sample |

The screwdriver's loop is clicks, not a tone: a rising line in 10 ms steps says nothing of
clicks 83 ms apart, so `the_screwdrivers_loop_ticks_at_its_level_and_stops_with_its_fade_out`
holds what a ratchet has instead (heard in the first frame, its level, the clicks a second,
every loop as loud as the next, silent after the fade-out). It is quieter than the other two
by rms (0.0071) and as sharp as a light hit by peak: a dry tick under a hum, short, as long
as a screw takes (20 or 30 ticks).

- **A loop is a background, a hit stands out of it.** The arc and the hum are set to about
  the same rms (0.015..0.016), the screwdriver's ratchet to half of it; the arc's peak (0.068 in that test) is two fifths of the quietest
  full-strength hit's (glass, 0.172) or less. Against the rms of the arc at the
  same place (`a_running_loop_does_not_drown_a_hit`, tests/effect_sight.rs, which asserts:
  every impact at full strength at least 6 dB over the rms of either loop, at strength 0.45
  not under it, and a full-strength hit raises the loudest 50 ms under a running arc by
  3 dB or more):

  | Loudest 50 ms of a hit against the arc's rms | metal | metal_bright | plastic | rubber | wood | glass |
  |---|---|---|---|---|---|---|
  | at strength 1 | +14.1 dB | +11.9 | +10.8 | +16.1 | +14.8 | +8.5 |
  | at strength 0.45 | +7.2 dB | +4.9 | +3.9 | +9.2 | +7.8 | +1.5 |
  | what it adds under a running arc, strength 1 / 0.45 | 13.0 / 6.8 dB | 11.2 / 5.3 | 8.4 / 3.4 | 15.2 / 8.8 | 13.3 / 7.1 | 8.2 / 3.1 |

  (With the arc's loop at volume 0.5 and the hum's at 0.3, as stage 3 first had them, the
  arc was as loud as the hits: rms 0.049 against a loudest 50 ms of 0.042 for glass at full
  strength, which rose 1.7 dB under it. Both loops were turned down by the same factor,
  0.32, so their balance, and everything that is held at the budget, is what it was.)
- **The start sound** (a defined effect `weld` with the arc's loop and a steel clank, both at
  volume 0.5): the first 0.1 s has rms 0.0943 with it and 0.0356 without; the second after
  that is the same to the bit, and a stream that goes on running plays it no more.
- **A drive** (`pitch: [0.5, 2]` on a stream of pitch 1.2, `volume: [0.4, 1]`, `motor_hum`):
  the strongest line is at 60.1 / 104.7 / 150.2 / 240.2 Hz at level 0 / 0.25 / 0.5 / 1
  (100 Hz × 1.2 × the mix), the rms 0.0060 / 0.0102 / 0.0150 at 0 / 0.5 / 1. A gear on a
  motor whose stream reads `physics.Velocity` `/angvel`: 84.2 Hz at 2 rad/s, 156.0 Hz at
  8 rad/s.
- **Paused** (the same `weld` at 0.5): rms 0.0490 before, 0 while paused (once the fade-out
  is over), 0.0492 after `sim.resume`; nothing was seen to turn on. **Restored**: 0.0489
  before the snapshot, 0.0493 after the restore, one start sound in all. The shipped hum
  (a second of it, tests/effect_sight.rs): 0.0157 before, silent 0.249 s after the pause,
  0.0157 half a second after the resume, no step between two samples larger than its own.
- **Twenty streams** (15 arcs, 5 hums) ask for 2.28 and are held at 0.75: sixteen have a
  voice, four hums are `capped`; peak 0.268, rms 0.0636 (as with the loops at 0.5 and 0.3,
  which asked for 7.12: at the budget the level is the budget's). With twelve parts
  (marbles, weights, gears) dropped on the bench under them and a marble destroyed: peak
  0.571, no sample clipped. Thirty mixed parts dropped at once under twenty streams peak at
  0.549 (alone, in the same test: 0.492); thirty weights one after the other at **0.729**
  (alone 0.656): 0.02 under the knee of the limiter (0.75), which is where twenty loops at
  their budget and the loudest heap end up ("Known limits"). (This page gave 0.469, 0.563
  and 0.710 before the review. The code as it is measures 0.571, 0.549 and 0.729 with the
  loops at their old volumes as well, and the review changed nothing that is heard at the
  budget, so the old numbers were most likely out of date; they could not be measured
  again.)
- `golden_render_of_running_streams`: a second and a half of the workshop with an arc
  switched on at frame 10 and off at frame 60 and a hum whose drive rises from frame 20; a
  frame and 1/60 s of the offline mixer each. The hash over the 90 renders
  (`edc180b02304f388`), 90 frames with sound in them and the peak 0.0727 are the same
  natively and in wasm.

**Levels.** Each variant rendered alone, offline (48 kHz), at the listener, pitch 1: the peak
at three strengths for the first variant, then the range over the three variants at strength
1. Length: until the sound has fallen under 1 % of its peak for good. Centroid: the mean
frequency weighted by power. `cargo test -p gravivarg --test effect measure_ -- --ignored
--nocapture` prints the table.

| Effect | Volume | Peak at 0.2 / 0.5 / 1 | Peak (variants) | Rms | Length s | Centroid Hz |
|---|---|---|---|---|---|---|
| `impact_metal` | 0.28 | 0.038 / 0.094 / 0.188 | 0.188..0.210 | 0.032..0.035 | 0.33..0.42 | 695..831 |
| `impact_metal_bright` | 0.3 | 0.039 / 0.097 / 0.195 | 0.190..0.202 | 0.028..0.029 | 0.26..0.30 | 1434..1719 |
| `impact_plastic` | 0.42 | 0.040 / 0.101 / 0.202 | 0.141..0.202 | 0.032..0.041 | 0.08..0.09 | 445..513 |
| `impact_rubber` | 0.3 | 0.042 / 0.104 / 0.208 | 0.197..0.211 | 0.047..0.050 | 0.21..0.25 | 133..156 |
| `impact_wood` | 0.38 | 0.041 / 0.103 / 0.207 | 0.187..0.207 | 0.041..0.046 | 0.16..0.20 | 269..301 |
| `impact_glass` | 0.37 | 0.040 / 0.101 / 0.202 | 0.181..0.206 | 0.026..0.027 | 0.12..0.15 | 4026..4622 |
| `destroy_metal` | 0.5 | 0.052 / 0.131 / 0.262 | 0.261..0.270 | 0.060 | 0.30..0.34 | 467..538 |
| `destroy_plastic` | 0.5 | 0.068 / 0.169 / 0.338 | 0.336..0.348 | 0.052..0.053 | 0.08..0.09 | 2051..2303 |
| `destroy_rubber` | 0.5 | 0.061 / 0.152 / 0.304 | 0.291..0.317 | 0.070..0.075 | 0.26..0.30 | 173..207 |
| `destroy_wood` | 0.5 | 0.076 / 0.189 / 0.379 | 0.362..0.379 | 0.050..0.051 | 0.18..0.22 | 1097..1223 |
| `destroy_glass` | 0.5 | 0.072 / 0.180 / 0.360 | 0.360..0.361 | 0.042..0.052 | 0.45..0.53 | 5507..5999 |
| `break` | 0.7 | 0.079 / 0.198 / 0.397 | 0.393..0.399 | 0.094..0.095 | 0.16..0.18 | 709..819 |
| `break_weld` | 0.6 | 0.067 / 0.168 / 0.336 | 0.336..0.348 | 0.070 | 0.25..0.29 | 918..1049 |
| `break_screw` | 0.66 | 0.068 / 0.171 / 0.342 | 0.342..0.357 | 0.077..0.078 | 0.14..0.16 | 1451..1660 |
| `break_bolt` | 0.69 | 0.080 / 0.200 / 0.400 | 0.399..0.400 | 0.095 | 0.35..0.39 | 392..455 |
| `break_hinge` | 0.62 | 0.083 / 0.209 / 0.417 | 0.417..0.418 | 0.099 | 0.22..0.25 | 455..515 |
| `break_spring` | 0.48 | 0.068 / 0.170 / 0.340 | 0.339..0.341 | 0.080 | 0.42..0.50 | 677..768 |
| `break_dock` | 0.4 | 0.040 / 0.099 / 0.199 | 0.179..0.205 | 0.038..0.039 | 0.058..0.064 | 1095..1232 |
| `dock` | 0.32 | 0.033 / 0.081 / 0.163 | 0.140..0.163 | 0.022..0.023 | 0.062..0.080 | 2888..3244 |
| `switch` | 0.22 | 0.034 / 0.084 / 0.167 | 0.127..0.167 | 0.024..0.029 | 0.022..0.027 | 6335..7370 |
| `power_spark` | 0.36 | 0.054 / 0.136 / 0.271 | 0.221..0.271 | 0.034..0.038 | 0.046..0.052 | 4338..4584 |
| `bend` | 0.3 | 0.032 / 0.080 / 0.161 | 0.133..0.161 | 0.024..0.025 | 0.040..0.046 | 680..778 |
| `bend_weld` | 0.3 | 0.032 / 0.080 / 0.161 | 0.135..0.161 | 0.032..0.033 | 0.050..0.058 | 378..450 |

- The level is linear in the strength (half the strength, half the peak) and nothing clips
  (`clipped: 0` in every render). The impact volumes were set so that every impact peaks near
  0.2 at full strength; a destruction is louder (0.26..0.38) and, for glass, three times
  longer than its clink.
- `no_effect_clips_and_three_parts_in_a_frame_stay_under_the_knee` renders every variant at
  strength 1 at pitch 0.5 and 2, in the middle of the bench and at its edge: an impact stays
  under 0.3 and a destruction under 0.5 (the loudest alone: 0.379). **Three parts that hit
  the bench in the same frame** (steel, glass and plastic on wood: four sounds that ask for
  1.45 together, started at 0.9 / 1.45 of that by the level budget; every combination of
  variants) peak at 0.432 at worst.
- **A break is heard over a hit** (`a_break_is_heard_over_the_hardest_hit_and_never_clips`;
  the six breaks of parts giving way, not `break_dock`: a plug pulled out is a pop at 0.16 to
  0.2, under the hardest hit, and nothing broke).
  A break plays at strength 0.7 (the load just over the limit) to 1 (twice the limit, and
  every blow that breaks). Nobody on this job can hear, so "heard over" is two numbers, each
  against every impact effect and variant at full strength: the **peak** (the hardest hit is
  a rubber one, 0.211) and the **A-weighted level** of the first 0.2 s (the curve that says a
  thud at 150 Hz is heard 16 dB less well than a click at 1 kHz; by it the loudest hit is a
  steel one). The test holds every break variant at 0.7 to a peak of more than 1.1 times the
  hardest hit's and to 1.5 dB(A) or more over the loudest hit:

  | At strength 0.7 | Peak | Over the loudest hit, dB(A) | Loudest 20 ms, rms |
  |---|---|---|---|
  | `break` | 0.275..0.279 | +2.0..2.2 | 0.151..0.156 |
  | `break_weld` | 0.235..0.243 | +2.1 | 0.121..0.124 |
  | `break_screw` | 0.239..0.250 | +1.8..2.1 | 0.120..0.124 |
  | `break_bolt` | 0.279..0.280 | +1.8..2.3 | 0.174..0.177 |
  | `break_hinge` | 0.292..0.293 | +1.8..2.2 | 0.169..0.174 |
  | `break_spring` | 0.237..0.238 | +5.3..5.4 | 0.150..0.152 |

  At full strength each is 3.1 dB more. The first tuning of five of them failed this: their
  peaks were 9 to 15 % over the hardest hit's and their A-weighted level 2.6 to 3.5 dB
  **under** a steel hit's (the hinge's pop, low and round, 8.8 dB under), because a snap of
  0.03 s has little in it for the ear. They were retuned (frequency towards 1 kHz where the
  kind allows, longer decay, less crack for the low ones, volume) until both numbers held.
  The raw energy of the loudest 20 ms is not what the test holds: a rubber thud has 0.127
  there, a little more than the weld's and the screw's snap, which are 13 dB(A) over it.
  **Nothing clips**: every break at 0.7 with the two hardest hits in one frame stays under
  the knee (0.75); all six breaks at full strength with both hits in one frame peak at
  0.312, no sample over full scale (a frame's sounds share the level budget of 0.9).
  `cargo test -p gravivarg --test effect_sound measure_candidates -- --ignored --nocapture`
  with `GV_CANDIDATES=<file>` measures candidate sounds from a JSON file the same way
  (`{"name": {"ref": ["synth:snap?..", ..], "volume": 0.6}}`): how the six were tuned.
- **A creak is under the break that ends it**
  (`a_creak_is_quieter_than_the_break_that_ends_it_told_apart_and_never_clips`). Nobody on
  this job can hear, so a creak is numbers. Each variant of `bend` and `bend_weld` at full
  strength (a creak plays at 0.5 to 1) peaks at 0.133 to 0.161, under 0.8 of the weakest
  break's peak (a weld at 0.7: 0.235), and its A-weighted level is 14.6 to 14.9 dB (`bend`)
  and 14.0 to 14.4 dB (`bend_weld`) **under** that break (the test holds 10 dB): a creak
  leads up to the snap and does not hide it. Each is over in under 0.06 s, so twenty a
  second stay ticks. A second of creak at twenty a second with `break_weld` at full strength
  at its end peaks at 0.417 (`bend`) and 0.444 (`bend_weld`), no sample clipped, and one or
  two voices are still sounding 0.05 s after it (ticks that short do not pile up). The two
  were built from `thud` with numbers (the candidates were measured as the breaks were,
  `measure_candidates`); the `ratchet` synth, the other kind that ticks, has its centroid at
  4 to 5.8 kHz whatever its `freq` (slow and low, 3 clicks at 20 a second with `freq` 120 Hz:
  4 900 Hz; one click with `freq` 100 to 300 Hz: 4 740 to 4 820 Hz), which is a click of
  plastic and no strained metal. No
  synth kind was added. Every effect at full strength peaks over 0.1 (a rule of
  tests/effect.rs that the first tuning of `bend`, at 0.086, failed: both volumes went from
  0.22 to 0.3).
- **Heaps** (tests/effect_sound.rs; the output of the mixer, the knee of its limiter is
  0.75): thirty mixed parts poured at once peak at 0.574; thirty weights one after the other
  at 0.684; thirty marbles and weights from one height (60 bursts in a tick, 3 sounds) at
  0.367; thirty heavy parts in a frame at 0.638 (before the level budget: over the knee);
  five parts destroyed in one tick at 0.416 at worst over 24 draws of the variants. No
  sample is over full scale in any of them.
- `golden_render_of_a_drop_scene`: a weight, a marble and a gear dropped on the bench, then
  the marble destroyed; 150 ticks, a frame and 1/60 s of the offline mixer after each. Seven
  bursts, 79 of the 150 ticks have sound in them, peak 0.337, rms 0.0279. The hash of all the
  samples (`7701f02e6ca1b227`) and the digest of the bursts (`4198d47012efd438`: of every
  field, so of the layer too, which for the bench's bursts is now that of the part that hit
  it) are the same natively and in wasm.

**Told apart.** Two sounds count as told apart when their centroids or their lengths (the
bands over the variants) are at least 1.3 apart. At one pitch the impact effects are, from
low to high: rubber, wood (1.73 above it), plastic (1.48 above wood, and 1.74 shorter), steel
(1.36 above plastic, and 3.6 times longer), the bright metals (1.73), glass (2.34); the three
variants of an effect differ by at most 1.20 in centroid and 1.26 in length. The destroy
effects: rubber, steel (2.26), wood (2.04), plastic (1.68, and 2.07 shorter), glass (2.39);
variants at most 1.20 and 1.19 apart. The break effects
(`the_breaks_of_different_kinds_are_told_apart`), from low to high: bolt (392..455 Hz,
0.35..0.39 s), hinge (455..515 Hz, 1.4 times shorter than the bolt), spring (677..768 Hz, and
the longest: 0.42..0.50 s), `break` (709..819 Hz, 2.4 times shorter than the spring), weld
(918..1049 Hz, 0.25..0.29 s), screw (1451..1660 Hz, the shortest); every pair is 1.3 apart in
centroid or in length, the variants of one at most 1.17. The two creaks: `bend_weld`
(378..450 Hz) and `bend` (680..778 Hz) are 1.51 apart in centroid, and each is told from
every break and from every hit, by its centroid or by its length (a creak is the shortest
sound there is, 0.04 to 0.06 s; the next is a plastic hit at 0.08 s); their variants differ
by less than 1.3.

The parts as they are played, each at the pitch of its mass, are told apart pair by pair
across materials, and so is every pair of impact effects at the two ends of the band the mass
moves the pitch in (`hits_of_different_materials_are_told_apart_whatever_the_parts_weigh`):

| Part | Effect | Pitch | Centroid Hz | Length s |
|---|---|---|---|---|
| marble (5.4 g) | `impact_glass` | 1.05 | 3899..4378 | 0.12..0.15 |
| weight (40 g) | `impact_metal` | 0.90 | 611..730 | 0.37..0.47 |
| screw (2 g) | `impact_metal` | 1.14 | 776..925 | 0.29..0.37 |
| gear_12 / gear_20 / gear_32 | `impact_plastic` | 1.10 / 1.00 / 0.93 | 486..559 / 445..513 / 411..472 | 0.07..0.10 |
| wheel (30 g) | `impact_rubber` | 0.92 | 122..143 | 0.23..0.27 |
| block (6 g) | `impact_wood` | 1.04 | 280..313 | 0.16..0.19 |
| anchor, drum | `impact_metal_bright` | 1.08, 1.02 | 1404..1755 | 0.24..0.29 |
| rod_5, rod_11, motor | `impact_metal` | 1.00, 0.94, 0.95 | 642..823 | 0.33..0.45 |
| the bench (no mass) | `impact_wood` | 0.88 | 236..265 | 0.18..0.23 |

A destroyed part is heard at the pitch of its mass too; every loose kind of the catalog
destroyed is told apart from the kinds of every other material
(`destroyed_parts_of_different_materials_are_told_apart_as_they_are_played`: glass
5088..5560 Hz, steel 362..536 Hz and 0.26..0.38 s, plastic 1312..2277 Hz and 0.07..0.10 s,
rubber 149..179 Hz, wood 728..827 Hz and 0.18..0.21 s).

## API (`effect.*`)

Typed params and results (`rpc.discover {group: "effect"}`); results are declared in
`apps/gravivarg/src/results.rs` and checked by tests/api_results.rs.

| Method | Flags | Params | Result |
|---|---|---|---|
| `effect.emit` | scriptable, not mutating | `{effect, pos: [x, y], layer?, strength? (0..1, 1), dir?, pitch? (0.05..8, 1)}` | `{emitted: true}`: the same whatever the effect is |
| `effect.list` | host | `{}` | `{effects: [{name, doc, file, package, variants, particles, loop}], impact, max_effects, skipped?: [{file, reason}]}` |
| `effect.info` | host | `{name}` | `{name, doc, file, package, sound?, particles: [recipes, every field], loop?, soft, used_by: ["glass.impact"], stats}` |
| `effect.recent` | host | `{limit? (1..256, 32), after?}` | `{bursts: [...], next, missed, waiting, tick}` |
| `effect.stats` | host | `{}` | `{total, refused, effects: {name: counters}, impacts, particles, streams, waiting, recent, pairs, audio: on \| suspended \| absent, max_bursts_per_tick, max_sounds_per_frame}` |
| `effect.streams` | host | `{entity?, limit? (1..1024, 256)}` | `{streams: [...], total, on, held, paused, audio, max_held, max_driven, asked, budget, tick}` |
| `effect.define` | control only, no rollback | `{name, sound?, particles?, loop?, soft?, doc?}` | `{replaced, effect: <effect.info>}` |

- `effect.emit` is the one method a script may call (`gv.call("effect.emit", ...)`): inside a
  tick it queues a burst of that tick, between ticks it goes to the pool. What
  `rpc.discover` says of it says what is seen too: `strength` scales the sound and the
  number of particles (none of a recipe under its `from`), `dir` is the way they fly,
  `layer` the depth they are drawn at; of the bursts emitted between ticks at most 64 wait
  for a frame. It reads no runtime
  data into its reply, so a script cannot branch on the table. Parameters out of range are
  INVALID_PARAMS with a hint (a name of 0 or more than 64 bytes, a position or direction that
  is no number or beyond ±1e6, a strength outside 0..1, a pitch outside 0.05..8).
- The five readers are `host`: they read runtime data (the table, the pool, the mixer), so
  scripts cannot call them.
- **There is no method that switches a stream.** `effect.Stream` is a component:
  `entity.set` / `entity.patch` (scriptable) switch it, `entity.get` reads it.
- A stream of `effect.streams`: `{entity, effect, known, on, strength, pitch, rate, pos (null:
  no `core.Transform2D`), dir, layer, emissions, drive?: {component, pointer, level, glow, fault?},
  loop?: {sound, state, would, volume, pitch, gain, voice?}}`. `loop.state`: `off` |
  `paused` | `unplaced` | `out_of_earshot` | `silent` (volume 0) | `capped` | `waiting` (held,
  the next frame starts it or its sound is loading) | `held` (a voice sounds for it) |
  `no_audio`. `loop.would` is what it would be with the simulation running and the audio on,
  derived from state the way the frame does it, so an agent that steps a paused engine reads
  `state: paused, would: held` and knows. `volume` and `pitch` are what it is held at (the
  drive and the budget in). `asked` is what the loops ask for together, `budget` (0.75)
  what they may add up to. `{entity}` asks for one stream (NOT_FOUND with a hint when the
  entity has none).
- `effect.stats.particles`: `{records, stream_records, max_records (512, in each half), made,
  records_made, records_dropped, drawn, thinned, held, max_drawn (4096), frames}`; the first
  six are counted in ticks (the same in every mode), `drawn`, `thinned`, `held` (the sprites
  of `drawn` that streams hold) and `frames` are what the frames did (0 without a
  renderer). `effect.stats.streams`: `{streams, on, emissions,
  over_rate, started, drive_faults}`.
- A burst of `effect.recent`: `{seq, tick, effect, pos, layer, strength, pitch, dir, source:
  impact | destroyed | api | stream_start | <name>, entity?, other?, known, particles,
  outcome, sound?, volume?, played_pitch?, gain?, voice?}`. `particles` is how many it made.
  The emissions of streams are not listed. A connector that broke is `source: "break"` with
  the connector as `entity` (joint.md). `outcome`: `pending` (the next frame decides) | `played` |
  `loading` | `merged` | `capped` | `too_old` | `no_audio` | `inaudible` | `silent` |
  `unknown` | `failed` | `dropped` | `settling`. Pass `next` as `after` to read on; `missed`
  counts what the list of 256 no longer holds.
- Counters: every emitted burst ends under exactly one of `dropped`, `played`, `loading`,
  `merged`, `capped`, `too_old`, `no_audio`, `inaudible`, `silent`, `unknown`, `failed`,
  `settling` (those still waiting for a frame excepted; one that still waited when the world
  was restored or replaced is `dropped`), or `streamed` (an emission of a stream that was
  kept: particles only); `particles` counts the particles its bursts made. The effects of the table are counted by name; the rows follow the table (an effect
  it no longer has loses its row when the table is read again).
- `effect.define` adds or replaces one effect in the runtime table (file `api`), checked like
  a table file (`unknown synth kind` with the hint of `audio.synths`). It is not state: no
  snapshot or save holds it; it stays when the packages are mounted again and goes when a
  table file is read again ("The table"). `effect.info` of a name the table lacks is
  NOT_FOUND with `data.similar` (a name longer than a name can be is answered at once,
  without the search).

## Determinism

- **Effects never change the state hash.** The table, the pool and the counters are runtime
  resources; `Burst` is a tick-local event; the systems read components and events and write
  only the pool and the mixer. `the_state_hash_does_not_depend_on_the_table_or_on_audio` runs
  one scripted session (drops, a destroy, a script that emits) with the shipped table, with
  audio that never gets a frame, with a suspended output, without the audio runtime, without
  core's `effects.json` and with an empty table: one hash.
- **Seen or not, the state is the same.** `golden_the_state_of_a_session_does_not_depend_on_who_watches`
  runs one scripted session in the workshop (streams switched from Luau and through the
  API: on, off, rate, strength, a whole new component, numbers that are none; an arc on a
  marble that falls and is destroyed; a hum driven by the speed of a gear; a stream of an
  effect nobody has and one whose drive reads nothing; drops, emits, a snapshot loaded in
  the middle) and takes the state hash seven times on the way: the seven hashes are the
  same with a frame after every tick, with no frame, with a frame every seventh tick, with
  a renderer's flag set so the frames compute the particles, without the audio runtime,
  with the simulation running under frames of a tick's length, and over an effects table
  that has no effect at all. What the ticks
  counted (bursts, particles, emissions, starts) is the same however it is watched, and
  pinned natively and in wasm. The golden picture's scene has one state hash with Metal and
  without a GPU (tests/effect_look.rs).
- **`effect.Stream` is the only state the plugin has**, and the stream system never writes
  it: emissions come from the tick, the rate and the entity (no accumulator), the loop from
  the component in every frame, and so is what it holds to look at (its glow), "seen to turn
  on" from a memory of the pool. A snapshot taken while streams run restores exactly; the
  pool forgets its particles with the restore.
- **What is seen is deterministic**: a record's seed comes from (tick, place in the tick),
  a particle's start from (seed, recipe, index) by integer mixing and `libm`, its flight
  from an f64 closed form with `libm::exp`, the clock from the world's tick and the
  picture's alpha. The same tick and alpha give the same sprite list, bit for bit, in two
  runs (`the_picture_clock_freezes_and_repeats`). The place of a hit in its tick does not
  depend on the streams of that tick (their emissions are ranked after everything else), so
  which variant a hit plays does not either.
- **A script that draws does not see the frames.** `render.draw` inside a tick answers from the
  call alone (no totals of what is live, never refused for what is live; render.md), so a hook
  that draws a marker in every tick, and keeps what it was told, has one state with a frame
  after every tick and with none (`a_script_that_draws_sprites_lives_with_and_without_frames`,
  tests/effect_bounds.rs; before, 200 ticks without a frame switched such a script off).
- **What stage 3 added to the state**: the component type `effect.Stream`, on no shipped
  part or scene. **No golden hash changed**: the registry recording
  (tests/data/registry_v1.txt) holds the catalog and the materials, not the component
  types, and every golden of a world (tests/workshop.rs, body_state.rs, kinds.rs,
  effect.rs, effect_state.rs) is what it was.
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

| Scene | Tick | `effect.motion` + `.impacts` + `.destroyed` + `.streams` + `.collect` | Share of the tick |
|---|---|---|---|
| rover on the marble pile, 300 ticks (392 bursts, 89 bodies awake) | 0.716..0.724 ms | 0.0021 + 0.0038 + 0.0002 + 0.0003 + 0.0022 ms | 1.12..1.23 % over two runs of five, medians 1.20 % and 1.18 % |
| 85 ropes on a floor (1021 bodies, falling asleep) | 1.40..1.42 ms | 0.0014 + 0.0006 + 0.0002 + 0.0004 + 0.0008 ms | 0.24..0.29 %, medians 0.28 % and 0.26 % |

(Stage 2, without `effect.streams` and without particle records: 0.0024 + 0.0042 + 0.0002 +
0.0019 ms, medians 1.19 % and 1.17 % on the rover scene. **A tick without streams costs
what it did**: `effect.streams` finds out in 0.3..0.4 µs that no stream is on, and
`effect.collect` keeps a record for the 43 of the 392 bursts that make particles.)

**The limit is 1.5 % of the tick in this profile** (`perf_effect_systems_share_of_the_tick`
asserts it for the median of five runs, with `effect.streams` counted in since stage 3). It
was 1 % when stage 2 was planned, and the rover
scene is over that: the limit was moved, on purpose, when the hits came to be weighed whole,
because the number is judged with the game's own code unoptimized against an optimized
physics step (agent-friction.md 86) and the whole tick got faster in the same change. Where
it stands: before the whole-hit rule the three systems took 0.90..0.96 % of a 0.775 ms tick
(7.1 µs). The rule needs how the bodies moved when the tick
began, which nothing keeps, so `effect.motion` walks the awake bodies in every tick: with it
the four took 1.87 %. Since then the lookups of the world by type got a hasher that does not
hash a `TypeId` again (every system of every tick is faster: the tick went from 0.775 to
0.737 ms), the motion is one store a body (24 ns), a tick's impact bursts are queued in one
go, and a burst costs one lookup by name less in each of three places: 8.7 µs for the four,
1.17..1.19 %. What is left is 2.4 µs for the memory and 4 µs for a hit from the impact to the
queue, in unoptimised game code. The way back under 1 % is not here: gv_physics has the speed a
pair closes at in hand when their contact starts (before the solver brakes them), and would
have to report it with the impact; then nothing is walked in every tick (an estimate: the
four without the memory are 6.3 µs, 0.85 %).

**Streams, particles and loops** (stage 3; the same profile, `perf_fifty_streams_on_the_rover_scene`,
`perf_particles_of_a_frame`, `perf_loops_of_a_frame`, and the fast-forward of
tests/effect_seen.rs):

| What | Measured | Of what |
|---|---|---|
| 50 streams at 60 a second on the rover scene (3 000 bursts a second; 64 of the tick's 100 are kept, the streams' half of the pool is full) | +0.048..0.051 ms a tick over five runs (`effect.streams` 0.031..0.033 ms, `effect.collect` 0.020 ms): **0.96..1.02 µs a burst** | 6.6..7.2 % of the scene's 0.71..0.75 ms tick; 0.3 % of a frame of 16.7 ms |
| 10 000 ticks without frames, two arcs at 60 a second and a shatter stream at 6 | 57..62 µs a tick with the table's particle recipes, 52.5..52.7 µs with the recipes taken out | 2 to 4.5 µs for each of the 2.1 records a tick; nothing per particle |
| `effect.particles`, 4 096 particles alive in 16 records of 256 sparks (`slide`, stretched) | 1.26..1.31 ms a frame | **0.31..0.32 µs a particle**; 8 % of a frame, in unoptimized game code |
| the same in 1 024 records of 4 (both halves of the pool full) | 1.38..1.44 ms a frame | |
| 131 072 alive in 512 records, thinned to 4 096 | 1.34..1.42 ms a frame | the cap holds the cost |
| `effect.loops`, 32 loops held (16 voices) | 0.022..0.023 ms a frame | 0.7 µs a loop |
| the same with a drive each (`physics.Velocity`, `/angvel`) | 0.031..0.032 ms a frame | **a drive costs 0.27..0.28 µs** a frame (`World::get_json_at`: the number at the pointer and nothing else of the component is written out; 0.63 µs when the whole component was) |
| 500 streams with drives (32 are read) | 0.143 ms a frame | 0.24 µs for a stream that is only ranked |
| 32 whose drive reads `/vars/x` of a `script.Script` that keeps a megabyte beside it in `vars` | 0.044..0.046 ms a frame | 0.4 µs more a drive than `/angvel` of a velocity (another component, a longer pointer) and nothing for the megabyte: the same component with and without it costs 0.050 and 0.051 ms a frame (`the_cost_of_a_drive_does_not_grow_with_what_else_the_component_holds`, tests/effect_bounds.rs). Written out whole it was 32 megabytes of JSON a frame |

- No budget was set for fifty streams before it was measured; the test holds what was
  measured with a margin of two (under 0.1 ms a tick) and says so. Where the microsecond a
  burst goes: a `Burst` owns the name of its effect (one allocation), is counted by name
  and ranked with the tick's other bursts, and 36 of every 100 are then dropped by the
  tick's cap. A stream system that did not queue what the cap will drop would be cheaper;
  it is not done because fifty arcs at once are not a scene of this game yet.
- The particle numbers are for the game's own code at opt-level 0 (the test profile): the
  frame computes a sine, a cosine and a hash for every particle, and one exponential for
  every recipe of every record. gv_render's own cost for 4 096 small sprites is 0.09 ms of
  extraction and about 0.06 ms of drawing in a release build (render.md).
- The bounds of the three tests are about twice what was measured or more (2.5 ms a frame
  of particles, 0.1 ms a tick for fifty streams; 0.1, 0.35 and 0.12 ms for the three rows
  of driven loops) and are there to show a regression, not to state a budget.

**The thresholds cost more than the brief allowed** (3 %): with a threshold on every dynamic
body, `physics.step` takes about 5 % longer, and `perf_the_thresholds_of_the_bodies` asserts
it stays under 8 % (the median step with the thresholds against the mean of the medians of
two runs without; two runs of the same scene without differ by up to 1.3 %):

| Scene | Without thresholds (twice) | With | More (medians), five runs of the test |
|---|---|---|---|
| rover on the marble pile, 120 ticks | 0.619, 0.618 ms | 0.651 ms | +3.0, +4.3, +5.2, +5.9, +6.8 % |
| 85 ropes falling, 60 ticks | 2.871, 2.891 ms | 3.028 ms | +4.6, +5.1, +5.2, +5.4, +5.4 % |

(The times are those of the +5.2 % and +5.1 % runs; the machine was busy with other builds
during all five. Measured before the review at +4.2..+5.8 %.) The time
goes into rapier's walk over the contact pairs that ask for force events, once per substep
(8 in the workshop): two collider lookups and a sum of the pair's impulses for every touching
pair, whether or not anything is over a threshold. It is not patched here: the fix belongs in
the vendored rapier (keep the pair's threshold with the pair, sum only when a manifold
changed; agent-friction.md 79), and until then the cost is what this table says.

## Tests (natively and in wasm)

`apps/gravivarg/tests/effect.rs`:

- **Rest is silent**: the three scenes above settle, then 600 ticks without a burst or an
  impact. **A loaded scene settles in silence** (the start, a second load, not a restore,
  not with `settle_ticks` 0; one state hash). **A drop is heard once**, louder from higher;
  heavy parts louder and lower. **Slow hits are weighed whole**, whichever tick they land in.
- **Running machines** within the asserted bounds (rates above, pinned).
- **Destruction**: the material's effect once, in the tick that announces the body, where it
  was; a stated effect wins; one the table lacks plays nothing; `build.delete` is silent.
- **Principles**: an emit between ticks and from a script inside a tick; one state hash with
  the shipped table, an empty one and no audio; a fast-forward of 5 000 ticks (more than
  5 000 bursts, the pool stays small, a restore empties it).
- **Limits**: a tick keeps its 64 strongest; a frame starts each sound once, 12 at most and
  within the level budget, and hears as many ticks back as a frame may run; variant and
  jitter from the tick (pinned).
- **Hostile input**: 20 unusable table files (each left out whole with its reason), an
  overlay package, a bundle; every parameter of every method out of range.
- **Goldens**: the offline render of a drop scene; no effect clips; three parts in a frame
  stay under the knee.
- `the_impact_rule` feeds synthetic `physics.Impact`s: speed, energy, strength, pitch,
  chatter, mute materials, hands, non-finite values.
- tests/body.rs: `apply_writes_the_impact_threshold`, `every_part_of_the_workshop_reports_hits`.
- Ignored measuring tests (`measure_levels`, `measure_scenes`) print the tables of this page.

`tests/effect_sound.rs` (the numbers of "Content" and "Measured", asserted): every effect
louder with strength, never clipped, at the documented levels; materials told apart at one
pitch, as the parts are played, at the ends of the pitch band, and destroyed; a drop of every
kind is one burst a body as strong as its energy; a part set down at one speed sounds the
same whatever the phase; rolling and sliding are silent; the machines over 20 seconds; heaps
and the level budget; every hit heard at any frame rate and speed; the same hit sounds the
same whichever part was spawned first; where a sound is heard (the listener); a break is
heard over the hardest hit and never clips; the breaks of different kinds are told apart; a
creak is quieter than the break that ends it, told apart and never clips.

`tests/effect_state.rs`: sessions with and without effects end in the same state, exact
restores, the motion of the golden runs bit for bit, `scene.load {clear}` and restores
(nothing of the old world is heard, the counters add up), the threshold follows the body's
kind, bounds (3 000 defined effects, megabytes of input, a megabyte of name answered at once).

`tests/effect_rules.rs`: what an agent meets in a session; a defined effect stays while a
bundle is written; the `audio` results are declared; `effect.collect` is the last system of
PostTick; bundles.md states the bundle rule.

`tests/effect_seen.rs` (particles and streams; the pinned counts are the same in wasm):

- **State**: the session above, one hash however it is watched (`GOLDEN_SESSION`: 302
  bursts, 228 of them emissions, 587 particles in 233 records, 6 streams seen to turn on);
  a snapshot while streams run restores exactly; a stream never writes its component.
- **Emissions**: over 600 ticks at rates 0, 1, 7.5, 30 and 60 a second a stream emits rate
  × 10, within one (`GOLDEN_EMISSIONS`: 0, 10, 75, 300 and 600; 1 at 0.1 and 599 at 59.9),
  in every tick what the formula says for that tick alone, never two in a tick; six
  streams of 7.5 a second start in at least three different ticks, two of 1 a second are
  not in step; a burst is made at the entity's pose with the offset, the direction turned,
  on its layer.
- **Counts**: count × strength from `from`; the shipped table at strength 0.1, 0.5 and 1,
  and the sparks of steel on wood (0, 0, 3 and 4 at strength 0.37, 0.5, 0.73 and 1).
  `a_recipe_says_where_and_when_it_is_drawn`: `held`, `behind`, `hard` and `soft` through
  `effect.define` and `effect.info`, `soft` out of 0..1 refused with a hint; a held recipe
  emitted once is a flash, on a stream at 3 a second it is one sprite in every frame and no
  particle of the emissions.
- **Bounds**: a flood of 64 bursts of 256 particles in every tick for 600 ticks (512
  records, 4 096 drawn, 9 830 400 made, 37 888 records given way, every record thinned
  alike); the oldest gives way; streams and other bursts do not take each other's records
  (a hit among twenty arcs makes its four sparks; before the two halves: none);
  streams give way to a hit in the tick's cap (a hundred streams, 36 emissions dropped a
  tick, the hit kept); a fast-forward of 10 000 ticks, timed with and without the recipes.
- **Closed forms**: `flight` against RK4 at 0.1 ms for drags 0 to 100, with and against
  gravity, up to 10 s: the worst error is 1.9e-6 of the distance and 2.6e-6 of the speed
  (asserted: 2e-5, and 2 µm); the sprites of a burst against the numeric flight of each
  particle's own start: 5.2e-8 m at worst (asserted: 20 µm), sizes and colours between
  their ends, invisible at the end; frozen while paused, not drawn before the picture
  reaches the end of the tick, the same list for the same tick and alpha in two runs.
- **The surface**: 200 particles of a `slide` recipe under three times gravity never show
  beyond the plane, streaks included; without it, or without a direction, they do. A
  marble's hit throws the glints and the dust up.
- **Hostile input**: every field of `effect.Stream` (NaN, infinities, negatives, 1e38,
  wrong types, a pointer of 100 000 bytes, a component of 100 000 bytes, one that does not
  exist, unknown fields) through `entity.spawn`, `entity.set`, `entity.patch` (1 180
  refused with a structured error and a hint or a schema, 80 taken and then stepped,
  listed and snapshot exactly), from a script inside a tick, in scene files and kind
  files; the table's new fields (`from`, `surface`, `loop` and its fields) in table files
  (left out whole, one warning) and through `effect.define`.

`tests/effect_loops.rs` (what a stream sounds like, through `audio.render_offline`; the
numbers of "The loops" above): heard within the fade-in and silent after the fade-out; ends
with its stream (despawned, component removed, effect changed, out of earshot) and follows
its entity; the start sound once; the drive raises pitch and level (with one warning per
component and pointer for a drive that reads nothing); a gear that turns faster hums
higher; paused is silent and says why; a restored stream is heard again without a second
start sound; twenty streams keep the cap and the budget; heaps under twenty streams stay
under the knee; the budget leaves a few loops alone; the golden render.

`tests/effect_sight.rs` (what the eye and the ear get; the numbers of this page that are
about a part and a camera):

- **Where**: the dust of the bench is on the layer of the part that hit it; a hit on layer
  2 is behind a block on layer 3 and in front of one on layer 1; what a hit throws stays on
  its side of the surface; a spark appears with the contact that is seen.
- **The glow**: on a part that glides (0.00 mm off in every frame at four phases of a
  tick), turns and is switched; the same sprites in every frame at rates 60, 20, 1 and 0;
  the core lit in 120 of 120 pictures at every rate from 1 to 60. With a GPU: whole on a
  block at the workshop's camera (127 of 255 blue added above the core, 120 below; it was
  4.7 above, cut by the part), and at the same place of the picture at alpha 0.1 and 0.9.
- **Frames**: any frame rate shows the same motion; paused is frozen and the same session
  is the same picture; thirty parts dropped and twenty destroyed.
- **Heard**: `a_running_loop_does_not_drown_a_hit` (the table of "The loops"); a driven hum
  rises with speed; the pan follows a stream across the bench; pause fades and resume
  comes back without a click; twenty streams and a few hits stay under the knee (0.508).

`tests/effect_bounds.rs` (bounds and state under load; it counts the heap of its own thread
with a counting allocator):

- **Thinning**: 8 192 particles alive in rows of one still draw the budget (a share
  rounded down for every row drew none of them); the glow of eight arcs survives 160
  shattered marbles (24 held sprites, the smoke too, 4 017 of 4 096 drawn).
- **A script that draws** (`render.draw` from `on_tick`) has one state with and without
  frames, and is told the same.
- **State**: `golden_the_session_is_the_same_however_it_is_watched` (eight ways of watching
  a session of streams, hits, a script and restores, and the same over an empty effects
  table and over one of the largest recipes: one list of state hashes, one count, one
  digest of what the readers told); two runs draw the same sprites; twenty idle
  streams write nothing in 600 ticks; snapshots at awkward moments restore exactly; images
  without streams are read, images with bad streams refused; a new world has nothing of
  the old one.
- **Bounded**: 5 000 streams switched on by a script; a thousand ticks of 64 bursts of 256;
  10 000 ticks without a frame; a thousand held keys; the table reloaded a thousand times
  (the heap of the flood, of the ticks without a frame and of the reloads grows by less
  than 4 MiB; measured 0.2 and 0.02 MiB for the first two. The reloads free on the test's
  thread what an asset worker allocated, so their count falls, and that bound shows only a
  leak of megabytes).
- **Hostile input**: sprites, streams and definitions, synth parameters, files.
- **A drive** costs the same whatever else its component holds.

`tests/effect_stream_rules.rs`: an agent's session with streams against the counts of the
real engines; a hook switches streams; the state does not depend on frames when a hook
draws; `render.draw` and `render.stats` declare their results; `effect.emit` says that a
burst is seen; a particle colour has the range this page gives (alpha over 1 refused); the
orders of the systems; wrong input answered with a hint; the quick start of this page;
the rows of the readers; engine.md names the effect systems.

`tests/effect_look.rs` (macOS with a GPU; skipped elsewhere like gv_gfx's goldens):
`golden_what_effects_look_like` renders two pictures from the real path (the shipped table,
the workshop, ticks, a frame; 640 × 360, compared with `tests/golden/effects_seen.png` and
`effects_seen_workshop.png` under the tolerance rules of gv_gfx's golden test), at tick
156: a glass marble destroyed five ticks ago at the left, a marble thrown at the bench that
hit it four ticks ago in the middle (strength over 0.5: 4 glints, 6 puffs of dust), an arc
stream that has burnt for 36 ticks on the face of a wooden block at the right. The first
looks straight at the layers, the second is the middle of what the workshop's own camera
sees (5 degrees down: the camera that used to cut a glow on a part in half). Two runs give
the same pixels (0 differ) and the same counters, and the scene's state hash is the same
without a GPU. `look_at_every_effect` (ignored) is the tool the content was tuned with: a
sheet of every effect at three ages and two strengths, close and at the workshop's camera
(`GV_LOOK=arc,impact_wood`, `GV_LOOK_DIR=<folder>`); `look_at_hits` (ignored) throws six
kinds of parts at the bench at `GV_LOOK_SPEED` and shows the bench 2, 5, 9 and 16 ticks
later and each part close up.

## Known limits

- **A hit that closes at under 0.143 m/s can go unreported.** A hit whose two physics steps
  each stay under the threshold is no `physics.Impact` at all (physics.md, "Impacts"), so
  nothing here can weigh it: between `min_speed` (0.1 m/s) and twice the speed a step at the
  threshold takes (2 × 3.5 × 9.81 / 480 = 0.143 m/s) a hit is heard or not by where in a
  step it lands. Measured: 1 of 100 marbles set down at 0.13 m/s (closing at 0.135 m/s),
  none of 500 from 0.16 m/s on. A fix needs gv_physics to judge a hit by the impulse of its
  first two steps (agent-friction.md 80). Neither `min_speed` nor the 3.5 weights were moved
  for it: with `min_speed` over 0.143 m/s a part set down at 0.16 m/s would be heard or not
  by the ±10 % of the weighing, and the 3.5 weights are the margin that keeps rest and
  stacks silent.
- **Hits slower than 0.1 m/s make nothing** (a fall of less than 7 mm in the workshop), by
  `min_speed`: a part put down gently, a gear train at 3 rad/s. Lower `impact.min_speed` in a
  package's table to hear them; rest stays silent because resting contacts are under the
  threshold, not because of this number.
- **A tick over the cap drops bursts.** 86 marbles poured at once land in the same tick: 172
  bursts, 64 kept. A frame then starts one glass and one wood sound for all of them anyway.
- **Many hits of one material in a frame are one sound**, the loudest. A pile of marbles is a
  stream of single clinks (20..41 sounds a second), not a chorus.
- **The level budget is a frame's.** The tails of the frames before are not counted: a long
  run of loud frames is left to the limiter (the heaps above stay under its knee).
- **At the ends of the pitch band two destroy effects come close**: a steel part of 2 g and
  a wooden one of over 50 g would break 1.12 apart in centroid and 1.06 in length. The
  catalog has no such pair (its only wooden part weighs 6 g); the impact effects are apart
  at any masses.
- **The threshold is in newtons of one substep**: a project with other `substeps` reads the
  same hit differently (physics.md). The rule itself uses the impulse and does not care, but
  which hits are reported at all does.
- **Masses the body plugin does not know are infinitely heavy**: a dynamic body whose mass
  physics derives from its collider gets no threshold of its own and sounds at pitch 0.88.
- **Tuned by numbers, not by ear.** Levels, lengths and spectra are measured; whether a clank
  sounds like steel is for a listener to say.
- **Particles do not collide with the world.** The only thing a particle knows is the plane
  of its own burst (`surface: slide`). The pieces of a destroyed body fall through the
  bench and through other parts (in front of them, by their depth), the smoke of an arc
  rises through whatever is above it, and a spark thrown at a wall flies on. (Left for
  later with the seam in place: ADR 0009 §10.)
- **Effects cast no light.** An arc glows as sprites; the parts next to it are lit as they
  were (ADR 0009 §10).
- **Additive particles need something darker behind them.** Light is added to finished
  (tone-mapped) colour (render.md): over the workshop's light backboard a white glint
  burns out to a flat white disc and thin additive shards vanish. That is why half the
  shards of `destroy_glass` are alpha-blended pale-blue pieces and its glint is faint, and
  why sparks read best against the parts and the bench.
- **Rubber and plastic hits show next to nothing**, on purpose (two cream specks, three
  grey crumbs at full strength): at the workshop's camera a crumb is 2 or 3 px, seen on
  the wheel's black face and hardly over anything light.
- **A hit is small at the workshop's camera.** A weight thrown at full strength shows four
  or five sparks of up to a centimetre above the bench and puffs of dust beside its foot.
  Parts that reach the bench at 0.4 m/s show its dust and little of their own: the weight
  three sparks, the marble two glints, the wheel two crumbs, the brass anchor and the gear
  nothing.
- **Sparks know how soft the other thing is, not what it is.** `soft` is one number of the
  impact effect of what was hit; a recipe cannot ask for steel on steel only.
- **A stream's strength changes how many particles an emission makes, not how bright they
  are.** An arc at strength 0.1 holds its full glow (count × strength, rounded up: three
  sprites) and throws one spark an emission instead of two.
- **What a stream holds is there in the first frame after a restore**, with the loop (both
  are read from the component); its sparks and smoke start again from nothing.
- **A thinned frame can draw less than the budget.** A recipe keeps the same particles for
  as long as they live, so the places of those whose own life is over stay empty until the
  record goes (measured 4 017 of 4 096).
- **A sound carried across the bench is louder in the middle.** The mixer's pan is a
  balance (gv_audio: the far channel is turned down, the near one stays), so a stream at
  the listener's ±0.24 m is 2.6 dB under the same stream in the middle (0.0160 against
  0.0217). A pan of constant power would change the level of every positioned sound, and
  with it every level and every render hash of this page and of audio.md: not done here.
- **Streams of one effect that turn on in one frame are in phase**: their loops add up
  like one louder loop. The level budget bounds the sum; a different `pitch` on each makes
  them a chorus.
- **The loop budget is not the limiter.** Twenty loops at their budget (0.75) with the
  loudest heap of stage 2 on top peak at 0.729, 0.02 under the knee; anything louder on
  top of twenty loops is left to the limiter.
- **More than 16 loops in earshot**: the quietest are not heard at all (`capped`), and the
  drive is read for the 32 loudest before their drives only, so a loop that its drive
  would make the loudest can be missed when more than 32 are in earshot.
- **Loops are held by frames of a running simulation.** An engine that is stepped while
  paused holds none (`state: paused`); a drive's faults are counted by those frames only.
  With `--audio=off` voices advance only through `audio.render_offline`.
- **A drive reads a component the entity has.** The kinds of the catalog have no
  `physics.Velocity` component (physics writes velocities back only where one is), so a
  hum that follows a wheel's speed needs the component set on the part first
  (`drive.fault`: "the entity has no physics.Velocity"; agent-friction.md).
- **A tick over the cap drops emissions.** More than 64 emissions in a tick (65 streams at
  60 a second) lose the rest, counted `dropped`; hits are kept first.
- **Seven arcs fill the streams' half of the pool** (512 records; an arc's smoke lives
  1.3 s): with more, the oldest smoke goes early.
- **At most 64 `effect.emit` calls between two frames are taken** (stage 2's rule for
  bursts emitted between ticks): an agent that floods a paused engine sees 64 bursts and
  the rest counted `dropped` until a frame lets the next ones in.
- **Tuned by looking at stills.** Every effect was judged on headless renders at three
  ages; nobody watched them move.
