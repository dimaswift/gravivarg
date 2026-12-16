# Bodies and materials (apps/gravivarg, `body` plugin)

## Purpose

What a thing is made of. `body.Body` on an entity names its **material**; the world's table of
materials (`body.Materials`) says what that material weighs, how it grips and bounces and what
it looks like; `body::apply` writes that into the components physics and rendering read. Stage
1 of [ADR 0009](../adr/0009-core-entities.md) §2: the part of the model every later feature
(effects, joints that break, tools that weld what is weldable) asks "what is this made of?".

`apps/gravivarg/src/body.rs`. Tests: `apps/gravivarg/tests/body.rs`, `tests/body_copy.rs`,
`tests/kinds.rs`.

**It changes no behaviour of the workshop.** Every part and fixture got a `body.Body` that
gives it exactly the mass, inertia, centre, friction and restitution it had (tests/kinds.rs
compares every kind and the room with a recording made before, bit for bit), so machines move
as they did. State hashes changed, because the bodies and the table are state ("Determinism").

## Quick start (what an agent sends)

```
call body.materials {}                                  # steel, iron, aluminium, brass, copper, pom, rubber, wood, glass
call build.spawn {kind: "rod_7", pos: [0, 0.1], layer: 0}
call body.info {entity: <rod>}                          # steel, 7850 kg/m³, 1.74e-6 m³, 13.7 g, friction 0.5
call body.set {entity: <rod>, material: "copper"}       # 15.6 g, friction 0.55, looks like copper; inertia scaled with the mass
call body.set {entity: <rod>, friction: 0.9}            # its own friction, whatever it is made of
call body.set {entity: <rod>, clear: ["friction"]}      # the material's again
call body.define_material {name: "ice", density: 917, friction: 0.05, look: "pm/glass",
                           effects: {destroy: "shatter"}, tags: ["brittle"]}
call body.define_material {name: "copper", density: 4480, friction: 0.2}   # every copper body follows at once
call body.copy {entity: <rod>, by: [0.1, 0], turn: 0.5}  # a loose copy beside it, if there is room
call body.destroy {entity: <rod>}                       # marked; the next tick announces and removes it
```

## State

| Name | What | Fields |
|---|---|---|
| `body.Body` (component) | what the entity is made of | `material` (a name of the table; one the table lacks, or none, stands for the default material), `volume?` (m³, > 0, ≤ 1e6), `friction?` (0..=10), `restitution?` (0..=1), `look?` (a `render.Visual.material` key, ≤ 256 bytes), `impact_threshold?` (newtons, > 0, ≤ 1e18: how hard a hit on it must be to be reported and heard; without one it follows from the weight, "Applying") |
| `body.Destroy` (component) | the mark of `body.destroy` | `effect?` (instead of the material's `destroy` effect), `announced` (the `destroyed` signal was sent: the tick's note for whoever reads the mark while the signal is delivered; a mark cannot claim it) |
| `body.Materials` (resource) | the materials of this world | `default` (the material of a body that names none the table has; empty = no table yet), `materials: {name: Material}` (256 at most) |

`Material { density (kg/m³, 1e-3..=1e6), friction (0..=10), restitution (0..=1, default 0),
look (a visual material key; empty = none), effects {event: effect name}, tags [names],
props {name: number} }`. The three open maps (32 entries each, names of 1..=64 bytes, finite
numbers) are where later features put what they need (`effects.destroy`, the `weldable` tag,
a melting point), so a new property does not make old saves unreadable. A material's name is a
lower-case letter followed by lower-case letters, digits, `_`, `-` or `.` (64 at most).

A **body** is an entity with a `physics.Collider`. The optional fields of `body.Body` override
the material for that one body:

- `volume`: with one, the body's mass is density × volume, and its inertia keeps its ratio to
  the mass. Without one, its `physics.MassProps` stand as written. That mass is the whole
  body's: `physics.MassProps` of `mode: "add"` (a mass added to the colliders' own) become
  `mode: "replace"` with density × volume, and the centre and inertia they stated for the
  added mass are dropped (physics takes the colliders' centroid and their shape inertia at
  that mass, as for a body without `physics.MassProps`).
- `friction`, `restitution`: its own, instead of the material's.
- `look`: what its visual shows. None (or empty) leaves `render.Visual.material` alone: a
  cooked part keeps the materials baked into its mesh.

A collider without a `body.Body` counts as the default material (`body.info` on it says
`body: false`); nothing writes its components.

Everything is **checked when it is deserialized**, so a value out of range is refused wherever
it comes from: `entity.spawn` / `entity.set` / `entity.patch`, `world.set_resource`, scenes,
prefabs and kind files, snapshots, saves, API params. The error names the rule ("volume must
be > 0 and <= 1e6 m³, got -1e0 (a 20 mm cube is 8e-6)"; a binary image names the column
only, see Known limits). A table whose `default` is not one of its materials is refused too
(`check_invariants`).

## The table

The table of a world is **simulation state**: it is in snapshots and saves and in the state
hash, so a save carries the materials it was made with, and a material defined at run time
(`body.define_material`) survives save and load.

The **built-in table** is what a world without one gets: every
`<package>:/tables/materials.json` of the mounted packages, in package order. A later package
adds materials and replaces those of the same name, and may name another `default`:

```json
// packages/core/tables/materials.json (shortened)
{"doc": "...", "default": "steel",
 "materials": {
   "steel":  {"density": 7850.0, "friction": 0.5,  "look": "pm/steel_brushed", "tags": ["conductive", "magnetic", "metal", "weldable"]},
   "pom":    {"density": 1410.0, "friction": 0.3,  "look": "pm/plastic?tint=#e9e4d6", "tags": ["insulator", "plastic"]},
   "rubber": {"density": 1100.0, "friction": 1.0,  "look": "pm/rubber", "tags": ["elastic", "insulator"]}}}
```

Core's nine: steel (7850), iron (7870), aluminium (2700), brass (8500), copper (8960), pom
(1410), rubber (1100), wood (700), glass (2500). Every restitution is 0 for now: bounce comes
as its own change (ADR 0009 §2).

- A file that cannot be used (not JSON, an unknown field, a number out of range, a material
  stated twice in the file, a `default` that no file up to it defines) is **left out** with one warning (log target `body`), and
  the table is what the other files give; `body.materials` lists it in `skipped`
  (`{file, reason}`). It never panics and never holds up loading.
- No package has a table file: one material, `plain` (1000 kg/m³, friction 0.5), so that
  everything has a material. No file names a default: the first material by name (a warning).
- Imported bundles add no materials, like kinds: what things are made of is not theirs to
  change. A bundle's `tables/materials.json` is not read, and it is not dropped in silence
  either: `body.materials` lists it in `skipped` with that reason (and what to use instead:
  `body.define_material`, or a scene's `body.Materials` resource), with one warning.
- The built-in table is a runtime registry like the part catalog (derived from the mounted
  packages, not state); it is read again when packages are mounted again or a table file is
  read again (hot reload). **The table of a world is not**: once a world has one, the files no
  longer change it. `project.new` (a new world) starts from the built-in table again.

**When a world gets its table.** Whenever a world comes to exist without one (the first world,
an image or a save made before there were bodies, a table written empty), it is filled before
the next tick, **never lazily inside a tick**: the table files are critical content,
requested by the `body` prefetch (every frame and before every API tick), and the `body`
**loading gate** is closed while the world has no table, so no tick runs before it. Where files are read at once
(native, node) the world has its table from `BodyPlugin::build` on; with asynchronous IO (the
browser) the first tick waits for it like for any other content (`engine.wait_ready`), and
until then `body.*`, `build.spawn`, `editor.spawn`, `editor.duplicate` and `hand.spawn` answer
BAD_STATE "the materials table is still loading" with that hint (a hand's spawn key leaves a
note on the hand, and `build.Kit` placeholders stay as they are). A **restored snapshot or a
loaded save keeps its own table**, whatever the packages say now.

What a world's table already says when the built-in one arrives stays: the built-in materials
go under it (a scene may add a material before the packages' table is there), and the default
is the built-in one.

**A read never gives the world its table.** The prefetch does, and the methods that change
the world (`body.set`, `body.define_material`, `body.destroy`, the spawns). `body.materials`
and `body.info` asked in between (right after `world.set_resource` wrote an empty table, say)
answer from the table the world is about to get and store nothing: they are declared reads
(`mutates: false`), and the state hash after one is the hash before it.

**How to add a material.** For every world: write it into `tables/materials.json` of a
package (core, or a mod). For this world: `body.define_material` (or a scene's `resources:
{"body.Materials": {"materials": {...}}}`). Then `body.materials` shows it, a kind file or a
scene names it in `body.Body`, and `body.set {entity, material}` makes a body of it.

## Applying (`body::apply`)

`body::apply(app, entity)` makes the components of an entity with a `body.Body` what the body
and the table say. It is the **one writer**, for such an entity, of:

| Component | Written | When |
|---|---|---|
| `physics.Collider.friction`, `.restitution` | the body's own value, else the material's | the entity has a collider |
| `physics.MassProps.mass`, `.inertia` | mass = density × volume; inertia × (new mass / old mass) | the body states a `volume` and the mass differs from density × volume by more than 1e-6 of it (`MASS_TOLERANCE`). The centre is never touched. An entity without `physics.MassProps` gets `{mass}` |
| `physics.MassProps` of `mode: "add"` | `{mass: density × volume, mode: "replace"}` (no centre, no inertia) | the body states a `volume`: an added mass is not what the body weighs |
| `render.Visual.material` | the body's `look` | the body states a non-empty `look` and the entity has a visual |
| `physics.Collider.impact_threshold` | the body's own `impact_threshold`, else 3.5 × 9.81 m/s² × its mass, at least 0.05 N (`IMPACT_WEIGHTS`, `IMPACT_GRAVITY`, `IMPACT_FLOOR`) | the entity is a dynamic rigid body whose `physics.MassProps` state its whole mass (`mode: "replace"`), or the body states a threshold. A fixed or kinematic body, and one whose mass physics derives from its collider, has none unless the body states one (it takes the threshold of what hits it): a part made fixed loses the one it had as a dynamic body, and gets it back when it is dynamic again |

- It **writes only what differs**, so applying again changes nothing (the state hash stays).
- **The impact threshold** is what makes a hit a `physics.Impact` (physics.md), which the
  `effect` plugin turns into the sound of the two materials (effect.md, "Impacts"). It is 3.5
  times the weight the body would have under 9.81 m/s², whatever the world's gravity: in the
  workshop (0.981 m/s²) a resting part pushes with 1/35 of it, so rest reports nothing and a
  fall of 7 mm does. It follows the mass: `body.set {material}` or a new density rewrites it
  with the mass. `body::apply` returns whether it wrote anything.
- It **never stores a number physics refuses**: when density × volume is not a mass a body
  can have (1e-9..=1e9 kg, with an inertia in range), nothing of the mass is written and
  `body.info` says why in `problem`; `body.set` refuses such a volume, and
  `body.define_material` names the bodies in `refused`.
- Unknown material: the default one is applied.

Who calls it:

| Caller | What |
|---|---|
| `build::spawn` | the new part (every spawn path: `build.spawn`, the hand, the editor, `build.Kit`; a rope's segments are steel bodies too) |
| `body.set` | that body, at once, and the physics world has it without a tick (`sync_world`) |
| `body.define_material` | every body made of that material, in entity order (for the default material also the bodies that name none the table has) |
| the editor's settle (`editor.move`, undo, ...) | every body: in stasis no tick runs, so this is what applies a raw write there |
| the Tick system `body.apply`, order 185 | every body whose components may have been written raw (`entity.set`, `entity.patch`, a scene, a script, `world.set_resource` of the table, a restored image): after scripts (100) and `build.prepare` (180), before the hands (200) and physics (490), so that tick's physics has it |

A raw write is only that write; the next tick (or the editor's settle) applies it. Writing a
collider's friction raw on an entity with a body does not last: the body says what it is.
To change it, change the body (`body.set {friction}`).

### Cost

The Tick system does not ask every body every tick. gv_core keeps a **write version** per
column and per resource (`World::store_version::<T>()`, `World::resource_version::<R>()`: a
new number after every mutable borrow, reflected write, despawn that took a row, and restore;
runtime only, never saved or hashed). After a pass over every body the system remembers the
versions of `body.Body`, `body.Materials`, `physics.Collider`, `physics.MassProps` and
`render.Visual`:

- all the same: nothing it reads was written, so a pass would write nothing; it returns;
- only the visuals' differs: it asks the bodies that state a look, the only ones a visual
  matters to;
- anything else: one pass over the columns (each borrowed once).

`build.follow` (Tick 520) keeps every part, pin and fastener drawn at its layer's depth and
every rope's drawing on its ties. It borrows a visual for writing only when the depth or the
drawing changes, so a machine that runs without changing layers leaves the visuals' version
alone and the system returns at once. (It used to write every part's visual every tick; the
bodies that state a look were then asked every tick, which at the part limit, every part made
of a material with a look, was 1.65 % of the tick.)

Skipping is the same as passing and finding nothing to write, so it cannot change behaviour
(`a_tick_that_asks_no_body_is_the_tick_that_asks_them_all` runs a machine both ways, tick by
tick; `the_tick_notices_every_way_of_writing` writes every way there is).

Measured by `perf_body_apply_share_of_the_tick` (tests/perf.rs, `--ignored`; the engine's own
per-system clock; test profile: dependencies optimized, the game crate not), median of 5 runs:

| Scene | Bodies | `body.apply` per tick | Tick | Share |
|---|---|---|---|---|
| the rover on the marble pile, 600 ticks | 121 | 0.0017 ms | 0.76 ms | 0.21 % |
| the same with a look on every part | 121 | 0.0017 ms | 0.75 ms | 0.21 % |
| 85 ropes on a floor (the part limit), 300 ticks | 1020 | 0.0023 ms | 1.81 ms | 0.13 % |
| the same, every part made of copper (`body.set {material}`: a look on every part) | 1020 | 0.0027 ms | 1.85 ms | 0.13 % |

The test fails at 1 %. For comparison, a pass every tick cost 0.0107 ms on the rover (1.4 % of
its tick), and the first version, which fetched each body's components one by one
(`World::get` looks up the column and borrows it per call), 0.096 ms (11.4 %).

## API (`body.*`)

Typed params and results (`rpc.discover {group: "body"}`); results are declared in
`apps/gravivarg/src/results.rs` and checked by tests/api_results.rs.

| Method | Flags | Params | Result |
|---|---|---|---|
| `body.materials` | | `{}` | `{default, materials: {name: Material}, max_materials, skipped?: [{file, reason}]}` |
| `body.define_material` | mutates | `{name, density, friction, restitution?, look?, effects?, tags?, props?}`: adds the material or replaces it whole | `{name, replaced, bodies, changed, refused: [entity]}`: the bodies made of it, how many changed, and those whose mass could not follow |
| `body.info` | | `{entity}` (a body: it has a collider) | `{entity, body, material?, resolved, known, density, volume?, mass?, inertia?, center?, friction, restitution, impact_threshold?, look, tags, effects, overrides, destroying, problem?}` (`effects`: the material's effects by event, `{"impact": "clink_metal"}`: how it sounds and what it shows when hit, broken or destroyed; the inspector lists them) |
| `body.set` | mutates | `{entity, material?, volume?, friction?, restitution?, look?, impact_threshold?, clear?: ["volume" \| "friction" \| "restitution" \| "look" \| "impact_threshold"]}` | the body's `body.info` after the change |
| `body.destroy` | mutates | `{entity, effect?}` | `{entity, effect?, already}` |
| `body.copy` | mutates | `{entity, at \| by, turn?, layer?}`: a part; where the copy goes (`at` its origin, or `by` from the original's), how much more it is turned (rad), its layer (default the original's) | `{entity, of, kind, pos, rot, layer, dropped: [{component, pointer, id, dropped}]}` ("Copying") |

- `body.info`: `material` is what the body states, `resolved` the material that stands for
  it and `known` whether the table has the stated name (false: the default stands in).
  `mass`, `inertia` and `center` are what the physics world has for the body (what its
  components state when it is not in the physics world yet). `impact_threshold` is the
  threshold its collider has now (none: it reports only what a collider with a threshold
  hits it with), whether the body states it or its weight gave it. `overrides` lists what
  the body states itself (`impact_threshold` among them). `problem`: why its mass cannot be
  applied.
- `body.set`: an entity without a `body.Body` gets one. A `material` must be in the table
  (`unknown material 'coper'` with `data.similar` and `data.materials`); with it the body
  takes that material's look when it has one, unless the call states or clears `look`.
  `clear` makes the body take a value from its material again; a cleared `volume` leaves the
  mass as it is. To give a part back the materials baked into its mesh, clear `look` and set
  `render.Visual.material` to `""` (apply never writes an empty look).
- `body.define_material` on a full table (256) is BAD_STATE unless it replaces one.
- Errors are structured with hints: NOT_FOUND for a dead entity, BAD_STATE for an entity
  without a collider ("is not a body"), for a hand (`body.destroy`) and while the table
  loads, INVALID_PARAMS for values out of range (the rule and what was sent).
- `body.copy`: "Copying", below.

From Luau: `gv.call("body.set", {entity = e, material = "copper"})`; NaN and infinity arrive
as null, i.e. a value not stated.

## Copying

`body.copy {entity, at | by, turn?, layer?}` makes a **loose copy of one part** (stage 5, ADR
0009 §2): `gv_assets::scene::capture_entities` captures the part by NAME relative to its own
pose and `spawn_resolved` puts that value where the call says.

- **What the copy is**: every component of the original (`build.Part` with its kind and
  sockets, `body.Body`, `render.Visual`, `physics.Collider`, `physics.RigidBody`,
  `physics.MassProps`, its name, `effect.Stream`, ...) but its pose, its layer
  (`physics.DepthLayer`, and `render.Visual.z` at that layer's depth) and two things it never
  takes: the mark of a destruction (`body.Destroy`: the copy of a body about to go stays) and
  anything that joins it to something. A part holds no reference to its joints, pins, grips
  or ropes (they hold references to it), so the copy has none of them and no `joint.Stress`;
  a reference to another entity that a component of the original does hold is left out and
  listed in `dropped` (the field set to null, the element taken out of its list, or the whole
  component when it takes no value without it). A part of the catalog lists nothing there.
- **At rest**: velocities live in the physics world, not in components, so the copy starts
  still wherever the original was going. `turn` turns it about its own origin: its rotation
  is the original's plus `turn`.
- **Its script starts afresh with the same `vars`** (ADR 0009 §5): `script.Script` is copied
  apart from the capture, `vars` byte for byte (an entity id in them still names the entity
  it named: a copy does not remap them; a string that starts with `@` stays one), with
  `started: false` so its `on_spawn` runs in the next tick. A script the engine stopped for an
  error (`error` set) runs again without the error; one switched off on purpose
  (`enabled: false`, no error) stays off.
- **Refused where `build.spawn` refuses a part of its kind**, changing nothing, with a hint:
  no room (`spawn_blockers` with the room of its kind, on its layer: the original itself is in
  the way of a copy in place on its own layer; `blocked_by` lists what is), outside the
  workshop (`BOUNDS`), a layer outside 0..=7, a full workshop (`MAX_PARTS`: `parts`,
  `max_parts`), while the catalog or the table loads. Also refused: `at` with `by` or neither
  (INVALID_PARAMS; `by: [0, 0]` with another `layer` copies in place), numbers that are none,
  something that is not a part (BAD_STATE: no collider; a body without a `build.Part`, as the
  bench or one made with `entity.spawn`, since the room check and the part limit need a
  kind), a hand, a rope or one of its segments (a rope is no body of its own), and a part
  that carries a component with no JSON form (UNSUPPORTED, `data.component` names it: remove
  it to copy the rest).
- **Made at once** (ADR 0009, principle 5): the call only writes state, the copy's components
  and its body in the physics world (`sync_world` before it returns, as `build.spawn`
  does). No signal, event or effect is born in it: the copy's `on_spawn` runs in the next
  tick, from `started: false`, which is state. So a snapshot taken right after the call steps
  where the run that went on steps (`a_copy_made_between_ticks_is_state_and_nothing_else`,
  and the principle-5 tests of tests/body.rs, between ticks and from a script inside a tick).
- **Cost**: no system and no component; one capture and one spawn of one entity per call. A
  world of copies at rest writes what a world of spawned parts writes
  (`copies_at_rest_write_what_parts_write`).

From Luau: `gv.call("body.copy", {entity = self.entity, by = {0, 0.05}})`; a refusal is an
error `gv.try_call` returns.

## Destroying

`body.destroy {entity, effect?}` **only marks** the body (`body.Destroy`). Nothing else
happens in the call: it is a state write, so a snapshot taken after it steps to the same state
as the run that went on.

| Tick stage | What |
|---|---|
| PostTick 890 `body.announce` | every marked body gets the signal **`destroyed`** `{entity, material, pos, layer, effect}` (`material`: the resolved one; `effect`: the one stated, else the material's `effects.destroy`, else null), once, in entity order, and is flagged `announced` |
| PostTick 900 `script.signals` | the scripts run: `on_destroyed(self, data)` of the body's own script, while the body is still there to read (`gv.get`, `body.info`) |
| PostTick 910 `body.remove` | every body this tick announced is removed through `build::delete`: with its pins, fasteners, ropes and what hung on it, as `build.delete` does; a hand that held it lets go |

- A body marked **between ticks** or **inside a tick before PostTick 890** (a script's
  `on_tick`, an agent call from a hook) is announced and removed by that (next) tick.
- A body marked **while the signals are delivered** (a script destroys another body in its
  `on_destroyed`) was not announced this tick: it stays, and the next tick announces it.
- **Nothing is removed unannounced.** `body.remove` goes by what `body.announce` sent in this
  very tick (a tick-local event), not by the mark's `announced`. No mark outlives the tick
  that announced it, so every mark `body.announce` finds gets its signal, also one that was
  written raw saying `announced: true` (`entity.set`, a scene, a script, an edited image).
- `build.delete` stays the **silent** removal for editing: no signal, no effect.
- Hands cannot be destroyed (BAD_STATE; `hand.leave`). Marking a marked body again changes
  nothing (`already: true`).
- The effect is played by the `effect` plugin (PostTick 895, between the announcement and
  the scripts): effect.md, "Destruction". Every shipped material names a `destroy` and an
  `impact` effect (`packages/core/tables/effects.json`).

## Kinds and scenes

Every kind file of `packages/core/prefabs/kinds/` states a `body.Body` (workshop.md, "The
catalog is data"), and so do the fixed bodies of `scenes/workshop.scene.json` (the bench, the
boards, the ceiling, the pegboard). A kind keeps its physics components as they were and adds
the body that agrees with them: `material`, the `volume` that gives today's mass (mass /
density, to the last bit of f32), and a `friction` override where the part's friction is not
its material's (the gears grip at 0.5, POM at 0.3; wood is 0.6, the block states 0.7 and the
bench 0.8). Rope segments are made in code: steel, 8 g each (`ROPE_MATERIAL`,
`ROPE_SEGMENT_VOLUME`).

A new kind or a mod's scene should state a body the same way; one that does not is the
default material, and its components stand as written.

## Determinism

- The table and the bodies are state: same input, same bytes, natively and in wasm (table
  files are JSON parsed to f32; the mass is one f32 product, the inertia one f64 division and
  product rounded to f32: no libm, no map iteration).
- `body.define_material` and the tick apply bodies in entity or column order; the announce
  and remove systems sort by entity.
- The write versions the tick system skips by are not state and differ from run to run; they
  decide only whether a pass that would write nothing is made.
- Because the bodies and the table are in the state, **every workshop golden hash changed**
  with this stage, and no behaviour did: with a temporary hook in `World::state_hash`, every
  state hash any test of the game takes (594 of them) and four runs of the game binary were
  digested before and after the change, in three parts: the motion columns
  (`core.Transform2D`, `physics.Velocity`), the physics world, and everything else except
  `body.*`. All were bit-equal. tests/kinds.rs keeps the per-kind proof: what every kind
  spawns (components, sockets, 3 ticks later, dropped on the bench) and the whole room,
  without the bodies, equal the recording of before (tests/data/kinds_v0.json), and each body
  gives exactly the recorded mass and friction.
- **Stage 2 changed the hashes again** and no behaviour: the materials name their effects,
  `body.Body` got `impact_threshold`, and the colliders of dynamic bodies carry their
  threshold (so `physics.Collider` and the bytes of `physics.World` differ). The same proof
  was repeated on 12 094 state hashes and four binary runs (effect.md, "Determinism");
  tests/kinds.rs now removes `body.Body` and the collider's `impact_threshold`, checks that
  the threshold is exactly `max(3.5 × 9.81 × mass, 0.05)`, and compares the rest with
  kinds_v0.json as before. tests/data/kinds_v1_hashes.json and registry_v1.txt were recorded
  again (the registry text differs only by the materials' `effects`).

## Tests (`apps/gravivarg/tests/body.rs`, natively and in wasm)

- **Table**: the packages' table (nine materials, steel the default); a package adds and
  replaces materials and the default; the table goes with the world (snapshot, save,
  `project.new`); with asynchronous IO no tick runs before the world has its table.
- **Apply**: a copper rod weighs what copper weighs (mass and inertia × 8960 / 7850, centre
  untouched) and steel again gives the old mass; overrides and `clear`; an unknown material is
  the default one; applying again changes nothing; `body.define_material` re-applies the
  bodies of the material; raw writes are applied by the next tick, and in stasis by the
  editor; the tick notices every way of writing and skipping the pass changes nothing.
- **Hostile input** on every way in (`entity.spawn` / `set` / `patch`, `world.set_resource`,
  scenes, table files, JSON and binary images, API params, scripts): NaN, infinities,
  negative and huge numbers, wrong types, unknown fields, over-long and empty names, too many
  entries: each is a structured refusal, the state hash is unchanged, nothing non-finite is
  ever stored.
- **Destroy**: announced once and then removed; marked during signal delivery: the next
  tick; destroyed by a script in its tick: gone after that tick; what held it lets go.
- **Principle 5** (ADR 0009): for every mutating method, called between ticks and from a
  Luau script inside a tick: snapshot, step, hash; restore, step, the same hash.
- `tests/body_state.rs` (natively and in wasm): the plugin as state. A snapshot right after
  every way of changing a body, in five scenes, steps like the run that went on, and so does
  one taken after the tick that removed a destroyed body (held, pinned, a pin's host, roped;
  a rod that carried two wheels steps on for 1500 ticks, also through a saved project and
  after `build.delete` between ticks); awkward things are destroyed once, a mark written raw
  never breaks a tick and nothing is removed unannounced; a thousand material round trips do
  not drift, applying what is applied writes nothing, a body with a volume weighs density ×
  volume whatever its `physics.MassProps` said; a snapshot keeps its table where the packages
  differ; hostile tables, hostile values by every door and edited images are refused or
  leave a valid world; the rover's golden run moves bit for bit as before the stage.
  `apply_writes_the_impact_threshold` (3.5 weights at 9.81 m/s², the floor, a stated one,
  fixed bodies none, it follows the mass, a resting world is not written) and
  `every_part_of_the_workshop_reports_hits` (the kind files carry no threshold: the body
  gives every part its own when it is made, and a scene saved and loaded gives the same
  colliders).
- `tests/body_copy.rs` (natively and in wasm): `body.copy`. The copy is the part (every
  component but its pose and layer, the same mass, at rest, joined to nothing) where `at`,
  `by`, `turn` and `layer` put it, and so is a copy of a copy; a part on a motor's axle,
  welded (with a Stress) and marked for destruction is copied loose and unmarked, and stays
  when the original goes; its script starts afresh with the same `vars` (ids and `@` strings
  as they were; a failed script runs again, one switched off stays off); every refusal (no
  room, bounds, layers, `at`/`by`, numbers that are none, a dead entity, no collider, a body
  made raw, a hand, a loose and a tied rope, a full workshop, a component with no JSON form)
  leaves the hash as it was;
  principle 5 with the original moving, scripted and marked; copies asleep write what
  spawned parts write.
- `tests/agent_view.rs`: what an agent is told (bundles add no materials; reads store
  nothing). `tests/kinds.rs`: the behaviour gate above. `tests/perf.rs`: the cost.
- `crates/gv_core/tests/core.rs`: the write versions (every way of writing gives a new one;
  reads and other columns do not; they are not state).

## Known limits

- Restitution is 0 in every built-in material; no part bounces yet.
- A material's `tags` and `props` are stored and listed but nothing reads them yet (the
  tool and joint stages ask `tags`). Its `effects.impact` and `effects.destroy` are played
  by the `effect` plugin; other events are stored for later features.
- Volume is stated, not derived from the collider: a kind file's author computes it
  (mass / density). A body without `volume` keeps the mass of its `physics.MassProps`.
- In the browser, a scene that patches a built-in material in part (or only names another
  `default`) before the table files arrived is refused: add whole materials there, or load
  the scene after `engine.wait_ready`.
- A refused **binary** image (a snapshot, a save) names the column or the resource and the
  row, not the rule that was broken (postcard keeps no message; engine-wide). The JSON image
  (`snapshot.import {format: "json"}`) says the rule.
- `body.copy` copies parts of the catalog only (the room check and the part limit go by the
  kind); a body made raw is copied with `entity.get` + `entity.spawn`. A whole machine is
  `machine.copy` (next).
