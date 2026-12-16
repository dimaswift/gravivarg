# Physics (gv_physics)

rapier2d `=0.36.1` (`enhanced-determinism`, `serde-serialize`) driven by plain-data ECS
components. Native and wasm produce bit-identical state; snapshots restore and continue
byte-exactly. Crate: `crates/gv_physics` (plugin `PhysicsPlugin`, plugin name `physics`).

```rust
app.add_plugin(gv_assets::AssetsPlugin::default()); // only needed for {"asset": ...} shapes
app.add_plugin(gv_physics::PhysicsPlugin::default());
```

Units: metres, radians (CCW positive), seconds, kilograms. The physics plane is XY (Y up).
Anchors, offsets and polygon points are in the entity's local frame (origin =
`core.Transform2D.pos`, rotated by `rot`) unless a field says "world".

## Quick start (what an agent sends)

```jsonc
// ground: a collider without RigidBody is an implicit fixed body
{"method": "entity.spawn", "params": {"name": "ground", "components": {
  "core.Transform2D": {"pos": [0, -0.5]},
  "physics.Collider": {"shape": {"cuboid": {"half_extents": [20, 0.5]}}}}}}
// a dynamic crate: every RigidBody/Collider field except `shape` is optional
{"method": "entity.spawn", "params": {"name": "crate", "components": {
  "core.Transform2D": {"pos": [0, 3]},
  "physics.RigidBody": {},
  "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.5]}}}}}}
// a motorized wheel: the joint lives on its own entity
{"method": "entity.spawn", "params": {"name": "axle", "components": {
  "physics.Joint": {"a": "0v0", "b": "2v0", "kind": {"revolute": {"anchor_a": [0, 3.5],
                    "motor": {"target_vel": 3, "max_force": 500}}}}}}}
{"method": "sim.step", "params": {"ticks": 60}}
{"method": "physics.raycast", "params": {"origin": [0, 10], "dir": [0, -1]}}
```

`core.Transform2D` is added at the origin when a physics entity has none. Bodies are created by
the next `physics.sync` (Tick 490), i.e. on the next `sim.step`; mutating `physics.*` methods
sync first, so they also work on entities spawned in the same batch.

## Components

All are registered by NAME with docs (`world.schemas` shows the JSON schemas). Every struct
uses `deny_unknown_fields`; invalid values (negative radius, NaN, `min > max` limits, < 3
polygon points, ...) are rejected when written, with a message naming the constraint.

### `physics.RigidBody` — `{}` = dynamic body

| field | default | meaning |
|---|---|---|
| `kind` | `dynamic` | `dynamic` \| `fixed` \| `kinematic_position` (moved by writing `core.Transform2D` every tick; pushes dynamic bodies) \| `kinematic_velocity` (moved by its velocity) |
| `linear_damping` | 0 | 1/s, ≥ 0 |
| `angular_damping` | 0 | 1/s, ≥ 0 |
| `gravity_scale` | 1 | multiplier on world gravity |
| `ccd` | false | sweep against moving bodies too (fast bodies always sweep fixed geometry) |
| `soft_ccd` | 0 | metres, ≥ 0: contacts are predicted this far ahead of the body along its motion in one physics step, so the solver stops it at what it is about to hit. Unlike `ccd` it honours depth layers, category bits and joints with `contacts_enabled: false`. Give it the distance the body may travel in one step (speed × dt / `substeps`) |
| `can_sleep` | true | may fall asleep at rest |
| `lock_rotation` | false | never rotates |

An entity with only `physics.Collider` gets an implicit fixed body (`physics.body` reports
`"implicit": true`).

### `physics.Velocity` — optional

`{linvel: [vx, vy] m/s (world), angvel: rad/s}`. Written by physics after every tick in which
it changed: a body at rest (asleep, or still) writes nothing, so a world at rest leaves the
column's write version alone (`a_world_at_rest_leaves_the_velocity_column_alone`; the sync
borrows the column for writing only to reset a fixed body's). Writing it
yourself (entity.set/patch, Lua) sets the body's velocity at the next sync. Also the initial
velocity when the body is created. Not added implicitly (`physics.body` always reports velocity).
A fixed body does not move: its Velocity is set to zero when it is created fixed or becomes fixed
(`kind: "fixed"`, or physics.RigidBody removed), and a non-zero Velocity written to a body that is
already fixed is reset to zero at the next sync with a warning in the log (`log.tail
{"target": "physics"}`), so the component never shows a velocity the body does not have. To move
it, make it `dynamic` or `kinematic_velocity` (both edits before the same tick work: the sync
applies the kind before the velocity).

### `physics.Collider` — minimal `{"shape": {"circle": {"radius": 0.5}}}`

| field | default | meaning |
|---|---|---|
| `shape` | required | see below |
| `offset` | `[0, 0]` | shape offset in the entity frame |
| `rotation` | 0 | shape rotation relative to the entity |
| `density` | 1 | kg/m², 0 (massless) or 1e-9..=1e9; mass = density × area unless `physics.MassProps` overrides |
| `friction` | 0.5 | Coulomb coefficient (pairs average) |
| `restitution` | 0 | bounciness 0..=1 (pairs average) |
| `sensor` | false | trigger: `sensor_enter`/`sensor_exit` signals, never pushes. Sensors also detect kinematic bodies against fixed ones |
| `layer` | 1 | category (membership) bits. Not the depth layer: that is `physics.DepthLayer` |
| `mask` | all bits | filter bits; two colliders interact iff each one's `layer` intersects the other's `mask` (and their depth layers meet) |
| `signals` | true | send contact/sensor signals to this entity |
| `impact_threshold` | none | newtons, > 0 and ≤ 1e18: report every hit on this collider that is harder than this as an impact (see [Impacts](#impacts)). None = the collider asks for no impacts. A pair is measured against the lower threshold of its two colliders |
| `impact_signal` | false | also send each of those impacts to this entity as the signal `impact` |

Shapes (externally tagged):

| shape | JSON | notes |
|---|---|---|
| circle | `{"circle": {"radius": 0.5}}` | |
| cuboid | `{"cuboid": {"half_extents": [0.5, 0.25]}}` | |
| capsule | `{"capsule": {"half_height": 0.5, "radius": 0.25}}` | along local Y |
| polygon | `{"polygon": {"points": [[x, y], ...]}}` | convex hull of ≥ 3 finite points; rejected when they span < 1 µm or all lie on one line |
| convex_parts | `{"convex_parts": {"parts": [[[x, y], ...], ...]}}` | one compound collider; gaps stay empty (holes are kept); every part follows the polygon rules |
| segment | `{"segment": {"a": [x, y], "b": [x, y]}}` | zero thickness |
| polyline | `{"polyline": {"points": [[x, y], ...]}}` | open chain, static terrain |
| asset | `{"asset": {"path": "core:/parts/gear.gvcol", "solid": false}}` | cooked gv_assets `Collider2D` (exact convex parts, holes kept). `solid: true` fills the holes: an outline that is convex (a beam with pin holes) becomes one polygon, any other gets the hull of every hole added to its parts. Needs the asset's `outlines`; without them the cooked parts are used as they are |

Asset shapes are requested with `Priority::Critical`. While the asset loads, the body exists
without a collider (`collider.status: "pending"`); a failed/missing asset gives
`collider.status: "error"` with the message (also listed by `physics.stats.collider_errors`) and is
looked up again every sync, so inserting the asset later (or fixing the file: gv_assets retries a
failed file once its stamp changes, or on `assets.reload`) heals it. A failed asset is not
"loading": it never holds the loading gate and is not re-read every frame. A part that breaks the
polygon rules (coincident or collinear points, e.g. in a mod's `.gvcol`) is a collider error too;
building a shape never panics. Collider assets that load as plain bytes are decoded once per
generation and cached by asset id (a reload replaces the cached copy).

Package `.gvcol` files are preloaded at mount (gv_assets), and the `"physics"` prefetcher
(`App::add_prefetch`) requests every asset shape before each gate check (engine frames,
`engine.wait_ready`, before `sim.step`, after every tick of a batch, after restores). So a body
spawned by the control plane or restored from a snapshot has its collider from its first tick;
a body spawned inside a tick with a file nobody preloaded gets it from the next tick, and the
batch ends at that tick for every driver.

`physics.body.collider.asset` = `{path, built_generation, current_generation, stale, hint}`. A hot
reload does not rebuild existing colliders: they keep the old shape and report `stale: true` (also
listed by `physics.stats.stale_colliders`), while new spawns get the new shape. To rebuild one,
remove `physics.Collider`, step one tick and set it again, or respawn the entity. After a restore
the build generation is unknown (`built_generation`/`stale` null) until the collider is rebuilt.

Changing `shape` rebuilds the collider; changing any other field updates it in place. Either way
the body's mass properties are recomputed. When a body's centre of mass changes (collider or
MassProps edit), its contacts are recomputed instead of recycled, so a resting body reacts at once.

### `physics.MassProps` — minimal `{"mass": 2.5}`

| field | default | meaning |
|---|---|---|
| `mass` | required | kg, 1e-9..=1e9 |
| `center` | colliders' centroid (replace) / `[0, 0]` (add) | entity-local centre of mass |
| `inertia` | collider inertia scaled to `mass`, parallel-axis moved to `center` (replace) / 0 (add) | kg·m² about the COM; 0 or 1e-15..=1e12 |
| `mode` | `replace` | `replace`: these ARE the mass properties (collider densities ignored); `add`: added on top of density mass |

Use it for CAD-derived values (cooked `PartDef.mass` / `center_of_mass` / `inertia`).

### `physics.Joint` — on its own entity

`{a: Entity, b: Entity, kind: {...}, contacts_enabled: false}`. Both `a` and `b` need a body
(RigidBody or Collider). Despawn the joint entity (or remove the component) to break the joint.

| kind | fields |
|---|---|
| `revolute` | `anchor_a`, `anchor_b` (default `[0, 0]`), `limits: [min, max]` rad (relative angle of b w.r.t. a), `motor` |
| `prismatic` | `axis` (in a's frame, non-zero; normalized, huge finite values included), `anchor_a`, `anchor_b`, `limits: [min, max]` m, `motor` |
| `fixed` | `anchor_a`, `anchor_b`, `angle` (rotation of b relative to a) |
| `rope` | `anchor_a`, `anchor_b`, `length` (m, > 0): the anchors stay at most `length` apart; closer, the rope is slack and pulls nothing, and both bodies turn freely. Write a new `length` to wind it in or out (rapier's rope joint: no stretch, no motor) |
| `spring` | `anchor_a`, `anchor_b` (default `[0, 0]`), `rest_length` (m, ≥ 0, required), `stiffness` (N/m, ≥ 0, required), `damping` (N·s/m, ≥ 0, default 0): a force along the line between the anchors, `stiffness` × (distance − `rest_length`) + `damping` × (rate of the distance), pulling them together when it is positive and pushing them apart when negative. It only pulls and pushes along that line: both bodies turn freely about their anchors and nothing keeps the spring straight (put a `prismatic` joint beside it for a guided spring). Every field is edited in place |

Motor: `{target_vel: 0, target_pos: 0, stiffness: 0, damping: 50, max_force: unlimited, model:
"acceleration"}`. Velocity motor: `target_vel` (+ `damping` as the gain). Servo: `target_pos` +
`stiffness > 0`. `model: "acceleration"` (default) makes gains independent of mass; `"force"`
uses raw forces/torques. `max_force` is a torque (N·m) for revolute joints and a force (N) for
prismatic ones. A fixed joint, a rope and a spring have no motor and no limits:
`physics.joint_motor` refuses them (`UNSUPPORTED`, with a hint; a spring is driven by writing
its own fields, e.g. `entity.patch {"component": "physics.Joint", "pointer":
"/kind/spring/rest_length", "value": 0.5}`).

Springs, measured (`tests/spring.rs`, with the workshop's settings and with the defaults,
natively and as wasm):

| scene | asserted | measured (workshop settings / defaults) |
|---|---|---|
| a weight hanging at rest on a spring (critically damped, 600 ticks) | stretch m·g/k within 2 %, load m·g within 1 %, no torque | stretch 0.010 % / 0.0005 % short; load m·g to 7 digits |
| a weight standing on a spring along a `prismatic` rail | squeezed by m·g/k within 2 %, load m·g within 1 % | 0.023 % / 0.002 % short; load m·g to 7 digits |
| a weight swinging on an undamped spring, five turns | period 2π·√(m/k) within 1 % | 0.22 % / 0.03 % long |
| `stiffness: 0` (a damper) | the weight sinks at m·g/c within 2 %, load m·g within 1 % | |
| two free weights on one spring, no gravity | they settle at `rest_length` within 2 %, their common centre stays | |

- The spring is rapier's `SpringJointBuilder`: a force-based motor on the distance between
  the anchors, solved with the other constraints of the step (not a force added before it).
  Huge values do not panic or produce a non-finite pose (`stiffness` 1e38 is tested); what a
  spring far stiffer than the step can follow does in between is rapier's.
- **The integration damps a swing by itself.** rapier solves the spring implicitly, which
  takes energy out of every turn, the more the fewer solver passes a turn has. A pass is one
  solver iteration of one physics step: a tick has `substeps` × `num_solver_iterations` of
  them, and raising either helps alike (it is not the physics steps that count). A turn of N
  passes keeps about exp(−2π²/N) of its amplitude. Measured with `damping: 0` on a swing of
  54 ticks a turn: with the defaults (4 iterations, 215 passes a turn) it keeps 91 % per turn
  (0.955, 0.871, 0.794 of the first drop); with `num_solver_iterations: 1` (54 passes) 69 %;
  with 4 substeps of one iteration (215 passes again) 91 %. With the workshop's settings a
  swing of 9.3 ticks a turn (75 passes) keeps about 77 % (0.85, 0.67, 0.51, 0.39). The period
  is right (the table above), the rest position and the load at rest are exact; a spring that
  has to keep ringing needs many passes per turn, or energy put back.
- When both `stiffness` and `damping` are below 1e-6 (`MIN_SPRING_GAIN`) the spring applies
  nothing at all, and the two bodies move exactly as without it. (rapier turns a motor with
  zero gains into a rigid distance lock; gv_physics takes the motor off instead.) Such a
  spring has nothing the solver works on, so its load reads zero with `solved: false` from
  the edit that switched it off, while its bodies move on.
- With the anchors on one point the line has no direction and the spring applies nothing in
  that step, whatever its `rest_length`.

A joint whose body is missing (entity without physics, despawned body, `a == b`, zero prismatic
axis) is kept with an error (`physics.joint` → `active: false, error`; `physics.stats.joint_errors`)
and becomes active as soon as the problem is fixed.

### Joint load: the force and torque a joint carries

`physics.step` measures what every joint did in the tick. Rust reads it with
`PhysicsState::joint_load(joint_entity) -> Option<JointLoad>` (after Tick 500); the API shows
it as `load` in `physics.joint`:

```jsonc
{"force": [0.0, 2.3544], "torque": 0.0706, "solved": true}
```

- **Convention.** It is the wrench the joint applied to its **second** body `b`. `force` is in
  newtons along world x and y; body `a` got the opposite force. `torque` is in N·m,
  counter-clockwise positive, taken about the joint's anchor on `b` where that anchor is in the
  world (`anchors_world[1]`). So it is what the joint transmits besides a force through that
  point: the bending moment of a weld, the torque of a motor or of an angle limit, the moment
  of the rows that keep a slider from turning; zero for a free hinge and for a rope. A weld
  that holds a beam up reads `force[1] > 0` with the beam as `b` and `< 0` with the wall as `b`.
- **What is counted.** Every row of the joint: locked directions, limits, the motor, a rope's
  pull, a spring's force. They are summed: a motor pushing against its own joint's limit cannot
  be told apart from the limit.
- **How.** rapier is vendored with one patch (`third_party/rapier2d/VENDORED.md`): when the
  solver writes a joint's impulses back it also adds up, row by row, the linear and angular
  impulse the row gave body 2, and notes where the joint's anchor on body 2 was before the
  step. After each of the tick's `substeps` rapier steps gv_physics reads that impulse, moves
  the angular part to the joint's anchor, and divides by the length of the solver pass it
  covers, `dt / substeps / num_solver_iterations`. The load is the mean over the steps of the
  tick in which the joint was solved. Nothing non-finite is ever stored. It is simulation
  state (in `physics.World`): snapshots carry it.
- **What it costs.** The step reads only the joints of bodies that are awake (the solver
  works on no others), so a joint that sleeps costs nothing and a world at rest is not looked
  at. Numbers under [Performance](#performance).
- **`solved`.** True when the solver worked on the joint in the last tick. A joint whose
  bodies sleep (or are disabled) is skipped by the solver: the load keeps the last values
  measured, with `solved: false`, until it wakes. A new joint reads zero, unsolved, until its
  first step, and so does a spring switched off (both gains under `MIN_SPRING_GAIN`), which
  the solver has no row for. `joint_load` is `None` (`load: null`) for a joint that is not in
  the physics world (see the errors above).

Measured against statics (`tests/joint_load.rs`, with the workshop's settings and with the
defaults, natively and as wasm; each within 1 % of the load for forces and 2 % for torques):

| scene | the joint reads |
|---|---|
| a beam (m, L) welded by its end to a fixed body | force m·g up, torque m·g·L/2; the same for each of 70 such beams, which rapier solves on its 4-wide rows |
| a second beam welded to the tip of the first | the weld between them: m₂·g and m₂·g·L₂/2; the root weld: both weights and both moments |
| a weight hanging on a hinge; on a rope | m·g, no torque; the rope's tension m·g |
| a weight hanging on a spring (`tests/spring.rs`) | m·g = k × its stretch, no torque |
| a bar on a hinge at one end and a rope at the other | half the weight each, no torque |
| a motor stalled against a load it cannot move | its `max_force` (below the limit: the torque its gain asks for, e.g. `damping` × speed error for the force model) |
| a weight held on a vertical slider by a position motor | m·g along the axis, plus m·g × offset when the weight's centre is beside the slider's anchor |
| a bar resting on a hinge's angle limit; a weight on a slider's limit | the weight and its moment |
| a bar spinning about a hinge at its end, no gravity | m·ω²·L/2 towards the pivot, no torque |

Limits of the number:

- **It is what the solver applied, not a static load.** Joint rows also pull anchors back
  together. After a teleport, a joint created with its anchors apart, a rope wound in, or
  while a chain of joints settles, that correction is part of the force. Measured: a
  cantilever of two welded beams under the default settings reads 7.6 % too much in its first
  tick (2533 N for 2354 N), 0.007 % too little at tick 10 and the weight to 7 digits at tick
  60; with the workshop's settings it is right to 6 digits from the first tick. Code that
  breaks a joint on overload should look at more than one tick, and not at the ticks right
  after it changed the joint.
- **At rest the load is in the poses.** A joint at rest holds its bodies a little apart (a
  weld under load is stretched by it), and that is what its rows answer: a world that starts
  in those poses reads the static load from its first tick, with no impulse carried over. A
  copy of a structure at rest (captured with `gv_assets::scene::capture_entities` and spawned
  beside it) reads within 0.07 % of its static load from its first tick, chains of 64 welds
  included, with the workshop's settings and with the defaults; the same copy with its bodies
  put back in the poses its joints were made in reads up to twice the load and breaks
  (joint.md, "A copy carries its load"). `warmstart_joints` does not change this: on against
  off, a chain of 16 welds made in one go moves the same to 2.4e-7 m over 120 ticks.
- **Several solver iterations.** With `num_solver_iterations` n > 1 rapier solves a step in n
  passes that each start their rows from zero, and keeps the impulses of the last pass only. The
  load is that of the last pass, 1/n of the step. A steady load reads exactly; a blow that an
  earlier pass absorbed is not seen. Measured: an impulse of m·g × 1 s on a welded beam has to
  read 61 times the beam's weight in its tick (m·g + J/dt at 60 Hz). It does with one iteration
  (the workshop's settings, or the defaults with `num_solver_iterations: 1`); with the default
  four the load stays at the weight. With one iteration every pass is measured, so impacts
  are read in full.
- **Sleeping joints** keep their last load (`solved: false`); it is not updated while they
  sleep, whatever is done to them without waking them.
- **A turning force is averaged.** The load is a mean over the tick: for a bar spinning at
  3 rad/s (0.05 rad a tick) the force read after a tick is 0.03 rad (workshop settings) or
  0.014 rad (defaults) off the line from the bar's centre to the pivot at that moment.
- **Loads that the statics do not fix are the solver's choice.** Two hinges on one bar, or a
  hinge and a stop with friction, can share a force along the bar any way: a bar of 5.65 N
  lying on a hinge and a stop reads 0.9 N along the bar at the hinge, which the friction on
  the stop balances. With a motor at its limit and the default four iterations of one sweep,
  the forces of a bar held by two hinges wander by up to 0.4 % from tick to tick (the motor's
  torque does not).
- Joints on multibody links are not measured (gv_physics creates none).

### `physics.DepthLayer` — `{"index": 0}`

The plane of interaction of the entity's body: an integer index (…, -1, 0, 1, …; adjacent
layers differ by 1).

- Two bodies that both have a depth layer touch only when the indices are equal. This holds for
  contacts, sensors, CCD and contact/sensor signals.
- A body **without** the component is on every layer (ground, walls, a scene that does not use
  layers at all).
- Joints ignore layers: a `physics.Joint` connects bodies on different layers (a pin or a weld
  between planes). That is the only way bodies on different layers act on each other.
- Category bits (`physics.Collider.layer` / `mask`) are tested as well: both filters must pass.
- Changing the index (component write or `physics.snap_layer`) is instant and keeps the pose and
  velocity. The body and everything it touched are woken, so a part resting on it falls and a
  part it lands on carries it. Contacts with the old layer end (`contact_end`), overlaps on the
  new one begin at the next step.
- `physics.snap_layer` is the checked way to change it: it refuses when a solid body on the
  target layer overlaps this one by more than a tolerance and names the blockers.

Implementation: the layer rides in the high bits of the rapier collider's `user_data` (the low
64 bits stay the entity), colliders with a layer enable rapier's pair-filter hooks, and the
filter (`layers::LayerHooks`) is a pure function of the two `user_data` values. Colliders
without a layer do not enable the hooks, so a scene without `physics.DepthLayer` runs exactly as
before (contact recycling included; pairs with a layered collider are re-filtered every step).

## `physics.Settings` (resource) — rapier integration parameters

A serialized resource (snapshots, state hash) with rapier's names and defaults; `{}` = rapier
defaults. Set it by NAME (`world.set_resource`, a scene's `"resources"` section, Lua
`gv.call("world.set_resource", …)`) or with `physics.settings` (validates with hints and applies at
once). Writes are validated: unknown fields, `length_unit <= 0` and out-of-range counts are rejected.

| field | default | meaning |
|---|---|---|
| `length_unit` | 1 | size of a typical object in metres (> 0). Scales every length tolerance: prediction distance 0.02×, allowed penetration 0.005×, max corrective velocity 3×/s, contact-recycle distance 0.05×, sleep threshold 0.05×/s. **Use ~0.05 for centimetre CAD parts**: with 1, gears with 4 mm teeth get contacts predicted 2 cm early, recycled across whole teeth, and slow parts fall asleep (< 0.1 m/s counts as "at rest") |
| `num_solver_iterations` | 4 | constraint solver iterations per step, 1..=64 (machinery: 8..12) |
| `num_internal_pgs_iterations` | 1 | PGS sweeps per solver iteration, 1..=16 |
| `num_internal_stabilization_iterations` | 1 | relax sweeps per solver iteration, 0..=16 |
| `max_ccd_substeps` | 1 | CCD substeps, 0..=16 (0 disables all CCD) |
| `warmstart_joints` | false | warm-start joint impulses (stiff joint assemblies converge faster) |
| `contact_recycling` | true | reuse contacts of pairs that moved less than the recycle distance |
| `substeps` | 1 | physics steps per tick, 1..=8, each over `core.Time.dt / substeps`: collision detection, solver and CCD all run that many times. Not a rapier parameter: `physics.step` reads it from the resource every tick |
| `contact_frequency` | 30 | Hz, 1..=1000: stiffness of the contact spring (rapier `contact_softness.natural_frequency`; contacts with a fixed body use twice the value, as rapier does). A resting body sinks about g / (2π·f)² into its support: 0.28 mm at 30 Hz, 0.017 mm at 120 Hz, several times that at the bottom of a pile |

`substeps` 1 and `contact_frequency` 30 step exactly as rapier's defaults do (the golden hashes
of scenes that do not set them are those of the physics before these fields existed, apart from
the two fields themselves in the serialized resource). See
[Small, fast parts](#small-fast-parts-what-keeps-them-out-of-each-other) for when to change them.

Application: `physics.sync` (Tick 490) copies the resource into the rapier world's
`IntegrationParameters` whenever they differ (first sync, after an edit, after a restore or JSON
import, after a rebuild from components) and then wakes every body (sleep thresholds depend on
`length_unit`). Pure assignments, so it is deterministic. A snapshot taken between an edit and the
next sync holds both values and continues identically. `physics.stats` reports `settings`,
`settings_pending` (edited but not yet synced) and `integration {applied, derived}` (the values
rapier steps with, plus the derived tolerances in metres).

## Small, fast parts: what keeps them out of each other

rapier's defaults suit metre-sized bodies at 60 Hz. Centimetre parts under real gravity are a
different regime: a part that has fallen 2 cm already moves 1 cm, the width of a rod, per
tick. Gravity is not the thing to change (motors, throws and pendulums would all slow down with
it). Four separate causes put such parts inside each other, each with its own remedy:

| cause | what you see | remedy |
|---|---|---|
| One collision pass per tick. `ccd` sweeps cover fixed geometry and bullets, not a part against a moving part, and not a jointed part | a dropped or thrown part ends up inside or behind another | `substeps` (less travel per collision pass) and `physics.RigidBody.soft_ccd` (contacts predicted along the motion) |
| Contacts are springs (30 Hz by default) | parts at the bottom of a pile or under a load rest tenths of a millimetre to millimetres inside what carries them | `contact_frequency` |
| A perforated part is a compound of thin pieces around its holes | two such parts that overlap once lock into each other (a piece of one sits in a hole of the other) and never come apart | `{"asset": {"path", "solid": true}}` for parts whose holes only take pins |
| Friction is solved only in the sweeps after the bodies move (above). A joint motor still asks for its speed there, the pull of its spring towards `target_pos` included, so a body standing on wheels whose motors hold an angle that a load has pulled them off rolls in those sweeps while the wheels themselves stay put: the body skids, and never sleeps | a parked vehicle under a load skids on held wheels (18.7 mm in 5 s for agent-friction #56's crane), the same whatever `max_force` | to hold a part still, a fixed joint at its angle (the workshop locks a parked motor's part that way), not a motor with stiffness |
| Solver order. With several solver iterations of one sweep each, a body that lands on two points at once (a gear on two teeth) gets the whole impact on the contact solved first: it spins, friction turns the spin into a sideways roll, and a large gear rocks on two teeth for ever instead of falling asleep | parts roll away from where they land; stacks never sleep | one solver iteration with several sweeps: `num_solver_iterations` 1, `num_internal_pgs_iterations` 4, `num_internal_stabilization_iterations` 8 |

What the three solver counts do in rapier 0.36 (per physics step, i.e. per substep): the step is
cut into `num_solver_iterations` equal parts, and each part runs `num_internal_pgs_iterations`
sweeps over joints and contact normals with position correction, moves the bodies, then runs
`num_internal_stabilization_iterations` sweeps without correction (normals and friction).
More iterations make joint chains and stacks stiffer; more sweeps make all the contacts of a
body agree before it moves. Contact sag grows with the length of one such part, so with a single
iteration the step itself has to be short (`substeps`) and the contacts stiff
(`contact_frequency`).

The workshop (workshop.md) runs parts of 1–7 cm weighing 2–40 g with

```json
"physics.Settings": {"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1,
  "num_internal_pgs_iterations": 4, "num_internal_stabilization_iterations": 8,
  "contact_frequency": 400.0}
```

Two more things matter there. **Mass ratios**: with one solver iteration a heavy body landing on
a light one is not held apart by a few sweeps; a 147 g gear dropped on a 3.3 g rod (45:1) at
real gravity pushed the rod through the bench. The workshop keeps the parts that land on each
other within a few times each other's mass (plastic gears, steel rods). **Top speed**: soft CCD
predicts contacts 85 mm ahead, and a gear at 20 m/s went through the teeth of the gear beside it
and stayed there; the workshop caps every part at 8 m/s (`cap_linear_speed`, Systems).
`contact_frequency` is not monotonic in its effects at this scale: 480 Hz left a gear_32 rocking
awake on a rod at scale 1, 380 Hz stretched a hand's grip 1.6 mm under a full press, 360 Hz let a
pushed gear sit 1.4 mm deep for 6 ticks; 400 Hz passed every bound. Re-measure the workshop
tests after any change to it.

`soft_ccd` 0.085 m on every part, and `solid` asset colliders. Measured there (the game's tests
assert these bounds): a resting kit and a pile of 86 marbles overlap by less than 0.1 mm and
fall asleep; a part dropped onto others is at most 1 mm inside them for one tick; a marble
thrown at 15 m/s (8 m/s after the top speed) stops on a rod. With rapier's defaults and
8 iterations the same scenes left parts 8 mm inside each other, some for good.

Check a scene with `physics.overlaps` (API below): it measures the shapes as they are, so it
also sees what the solver has given up on. A pair deeper than its `tolerance` for more than a
tick or two is stuck.

Limits that remain: a hard hit still squeezes light parts for a tick or two (the corrective
velocity is capped at 3 × `length_unit` per second); a heavy or strong body pressing on a stack
of light ones squeezes them while it presses (keep what pushes within a few times the mass of
what it pushes: the screws, nuts, bolts and weld rods of the workshop's tools, 0.4 to 1.7 g,
sink up to 3.4 mm under a 0.1 kg hand pushing with 5 N, workshop.md); a gear dropped from 30 cm still rolls a few centimetres.

## Resource and runtime state

- `physics.World` (`PhysicsState`, INSPECT = false): the whole rapier `PhysicsWorld` (bodies,
  colliders, impulse joints, broad/narrow phase, islands, CCD, gravity, integration parameters) +
  entity ↔ body/collider/joint maps + the component values last applied + poses/velocities last
  written + colliders removed since the last step. Binary snapshots store it as
  `{format, rapier version, gravity, postcard payload}`; `snapshot.export {"full": true}` emits the
  payload as base64 (`postcard_base64`), which `snapshot.import` restores exactly. A snapshot of
  another rapier version / format is not decoded: the world is rebuilt from the components at
  the next sync. The payload's layout is not part of the snapshot fingerprint, so a change to
  what it holds besides the rapier world (body/joint entries, removed colliders) must bump
  `STATE_FORMAT` (now 5: a joint entry holds its load, and a joint of the vendored rapier the
  impulse it applied, which rapier's version string does not show; the impact fields of
  `physics.Collider` and the spring joint came with format 5 too: an older payload that holds
  colliders is refused by the fingerprint of the `physics.Collider` column, and `spring` is the
  last joint kind, so the other kinds keep their bytes; format 4: a joint can be a
  rope; format 3: the body and collider values last applied carry `soft_ccd` and `solid`; format 2 added the depth layer last applied; a world of an older format is rebuilt from
  components like any foreign one). A test in `state.rs` pins that layout to the format number (the trace of
  `Payload<()>`, the payload with the rapier world left out), and a payload with bytes left over
  is refused as corrupt. Bodies keep their pose; only bodies with `physics.Velocity` keep their velocity
  (the others restart at rest); contacts, sleeping state and joint warm-start are reset. It is
  reported by a warning at the restore and at the rebuild, and by `physics.stats.rebuild`
  (`{format, rapier, pending}` of the foreign world; `rebuilt_from_components: true`). Until the
  rebuild has run, saving or exporting again keeps the foreign envelope, so the next load still
  rebuilds (nothing is lost by a save/load before the first tick).
  **A sync that no step follows.** rapier tells its island manager of a joint that was
  inserted, removed, rewired or edited only at the start of its next step, from queues its own
  bytes leave out. A sync outside the tick's `physics.sync` → `physics.step` pair leaves them
  filled: a mutating `physics.*` call between ticks, `gv_physics::sync_world` called by a game
  system after the step (the workshop's `build.*` methods and the removal of a destroyed body).
  A world serialized then is written as format 6 (`STATE_FORMAT_EDITS`): the format 5 payload,
  then those edits (`PendingIslandEdits`, vendored rapier patch 4), so the restored world's
  next step applies them as the saved one's does, in the same order. A world with nothing
  pending (every world after a tick whose PostTick synced nothing) is format 5 with the bytes
  and the state hash it always had; format 6 without edits, and either payload under the other
  label, is refused as corrupt. `PhysicsState::has_pending_island_edits` tells the two apart;
  `physics.stats.format` stays the payload's (5). Before this, such a snapshot was not exact:
  of 100 saves after a joint edit and a sync (10 edits, 5 ticks, 2 sets of settings) 61 differed
  from the run that went on at the first tick and 17 panicked in rapier's island check.
- `PhysicsRuntime` (runtime, not serialized; reset by a restore): step/sync/write-back
  timings, signal counters, decoded collider-asset cache (latest generation per asset), the
  asset generation each asset collider was built from (staleness reporting only), and two
  things a caller keeps an index up to date with:
  - **`moves: Moves`**, the log of the bodies whose solid box may have changed, in the order
    they did: made, teleported, given another collider or re-enabled by a sync, moved by the
    write-back, quarantined by the step, gone. A reader keeps `(moves.id(), moves.end())`
    and asks `moves.since(seq)` next time: the entities since (some more than once), or None
    when it cannot tell (another log: a restore made a new one; or more than `MOVES_KEPT` =
    65 536 entries since, the oldest dropped): then it builds its index again. The game's bends
    keep their `layers::Boxes` this way (joint.md, "What the system costs").
  - **The agreement**: the versions of the columns a sync reads (`core.Transform2D`,
    `physics.Velocity`, `RigidBody`, `Collider`, `MassProps`, `DepthLayer`, `Joint`;
    `World::store_version`) when the physics world last agreed with them: at the end of every
    `sync_world` (none while a collider waits for its asset, which a sync tries again), and
    kept by the write-back when they were unchanged since. See "A sync of what was written"
    under Systems.

## Systems

| stage | order | name | what |
|---|---|---|---|
| Tick | 490 | `physics.sync` | ECS → rapier: create/update/remove bodies, colliders, mass, joints; `core.Transform2D` writes = teleport (`kinematic_position`: next target pose); `physics.Velocity` writes = new velocity; despawn cleanup; an edit re-enables a quarantined body; rapier bodies no entity owns are removed |
| Tick | 500 | `physics.step` | `physics.Settings.substeps` rapier steps over `core.Time.dt` in all (a `kinematic_position` body moves an equal share of its way in each); the contact/sensor signals of all of them; the impacts of the tick (events and signals, Impacts below); the load of every joint (Joint load, above); perf span `physics.step`, gauges `physics.bodies/colliders/joints/awake` |
| Tick | 510 | `physics.writeback` | rapier → `core.Transform2D` (+ `physics.Velocity` if present and changed) for non-fixed bodies with a finite pose |
| PostRestore | 0 | `physics.post_restore` | reset runtime stats; warn if the world was rebuilt |
| – | – | `"physics"` prefetcher | not a system: `App::add_prefetch` runs `prefetch_collider_assets` (every asset collider, `Priority::Critical`, no sim state touched) before every gate check |

Scripts and game logic run before 490 (writes they make are applied the same tick); consumers
of contact signals and of `Impact` events run after 500 (e.g. the script plugin in PostTick). A game's own top speed
goes between 490 and 500: `PhysicsState::cap_linear_speed(entity, max)` slows a dynamic body
that moves faster than `max` m/s down to it, keeping its direction and spin (fixed, kinematic,
disabled and slower bodies are left alone), and catches a velocity written that same tick by
`physics.set_velocity` or `physics.Velocity` (the workshop's `build.top_speed` at 495).

Write-back keeps `core.Transform2D.rot` continuous: a wheel that turned 3 times reports ≈ 18.85,
not a value wrapped to ±π (`physics.body.angle` is the wrapped rapier angle).

**A sync of what was written.** `sync_world` looks at every body and every joint (0.26 ms for
2 000 bodies in the test profile), and a system that moves a few bodies after the step and
wants the physics world to have them before the next tick (the game's bends, joint.md) would
pay that for each of its ticks. `gv_physics::agreement(&world) -> Option<Agreement>` says that
the physics world agrees with the components (nothing a sync reads was written since a sync or
the write-back after it); `sync_written(&mut world, agreed, bodies, joints) -> bool` then does
what `sync_world` would do after writes, since `agreed`, of the `core.Transform2D` of `bodies`
and the `physics.Joint` of `joints` and of nothing else: the same steps (`update_body`, the
joint's), for those alone, in entity order, so a whole sync after it changes nothing. It is
`sync_world` (and returns true) when `agreed` is None, when any of the other columns was written
since it was taken, or when a rebuild is pending. The `core.Transform2D` column is not compared:
the caller vouches that it wrote the only body transforms since (between the write-back and
`joint.stress` only `build.follow` runs, and it moves the marks of fasteners and pins, which
are not bodies; a body moved there would reach the physics world at the next `physics.sync`, as
in any tick without bends). Tested in the game (`apps/gravivarg/tests/joint_series.rs`): after
every tick of a chain bending in series, a beam sagging alone, a rod swinging on a pin and a
block on a spring, a whole sync leaves the state hash as it is; with a system that pushes a
block between the write-back and the bends, the bends' sync is the whole world's and the same
holds.

## Non-finite state (rapier quarantine)

rapier disables ("quarantines") a body or collider whose state became non-finite (a
`physics.Velocity` of infinity written by a system, a solver that blew up) and rolls the body
back to its last valid pose with zero velocity. gv_physics
reports it: an error log naming the entities, `physics.body.quarantined` (+ `quarantine_hint`,
`enabled: false`) and `physics.stats.quarantined` (`[{entity, body, collider}]`). Write-back keeps
the last finite `core.Transform2D`. The next external edit of the entity's physics components (a
`core.Transform2D` teleport, a `physics.Velocity` write, a `physics.RigidBody`/`Collider`/
`MassProps` change) re-enables it, at its last finite pose; if its state is still invalid, rapier
disables it again at the next step.

Validation keeps agent and mod data out of that range: MassProps `mass` 1e-9..=1e9 and `inertia` 0
or 1e-15..=1e12, Collider `density` 0 or 1e-9..=1e9 and `restitution` 0..=1, no degenerate
polygons, `physics.set_gravity` / `physics.set_velocity` components at most 1e6. The gravity
in a `physics.World` that is rebuilt from components (a foreign format or rapier version) is
held to the same 1e6, or the import is refused whole. `physics.apply_impulse` refuses an
impulse that would take the body's velocity out of what an f32 holds (3e38 N·s on a 0.25 kg
part), with nothing changed; it does not cap the speed (a game's top speed is
`cap_linear_speed`, above). A shape size under zero in a `Collider` value made in Rust (JSON
never gets that far) is refused where the shape is built: collider status `error`, no box.

## Signals

`core::Signal { entity, name, data }`, sent to BOTH entities of a pair (unless that entity's
collider has `signals: false` or the entity is dead). `signals: false` also covers the end events
of the entity's own collider when it is rebuilt (shape edit) or removed; the other entity still
gets them with `removed: true`:

| name | when |
|---|---|
| `contact_begin` / `contact_end` | two solid colliders start / stop touching |
| `sensor_enter` / `sensor_exit` | a sensor starts / stops overlapping a collider |
| `impact` | a hit harder than the pair's `impact_threshold`; only to entities whose collider has `impact_signal: true` (not governed by `signals`). See [Impacts](#impacts) for its data |

For the contact and sensor signals, `data = {other, point, normal, impulse, removed}`: `point` = average world contact point, `normal`
= world unit normal pointing from the receiving entity toward `other`, `impulse` = total normal
impulse of the step (N·s), `removed` = the pair ended because a collider was removed/despawned.
`point`/`normal` are null for sensors and when no contact point exists. Order is canonical:
pairs sorted by (smaller entity, larger entity), rapier's order within a pair, the smaller entity's
copy first.

### Impacts

A contact signal says that two colliders touch; an impact says how hard they hit. A collider
asks for impacts with `impact_threshold` (newtons). `physics.step` then publishes, for every
pair of touching colliders whose normal force **rises above** the pair's threshold, one
tick-local event (Rust: `gv_physics::Impact`, registered with `App::add_event`):

```rust
// in a system after physics.step (Tick > 500, or PostTick):
for hit in app.events::<gv_physics::Impact>() { /* hit.a, hit.b, hit.point, hit.normal, hit.force, hit.impulse */ }
```

| field | meaning |
|---|---|
| `a`, `b` | the two entities, `a` the one with the lower id |
| `point` | where they hit, world m: the pair's contact points weighted by their impulses |
| `normal` | unit world normal from `a` to `b` |
| `force` | newtons: the pair's normal impulse in the physics step in which the force rose above the threshold, divided by the length of that step |
| `impulse` | N·s: the normal impulse the pair exchanged from that step to the end of the tick: the tick's part of the hit. For a body the hit stops within the tick, its mass × its change of speed (plus its weight × the time); see "`impulse` is the tick's part" below |

and, to each of the two entities whose collider has `impact_signal: true`, the signal `impact`
with `data = {other, point, normal, force, impulse}` (the event's numbers; `normal` points from
the receiving entity to `other`).

- **The pair's threshold is the lower one** of its two colliders'; a collider without one
  takes the other's, and a pair without any reports nothing. So a fragile part with a low
  threshold hears of every hit on it, whatever hits it.
- **Once per hit.** rapier keeps per pair whether the force was above the threshold in the
  step before. An impact is the step in which it rose above it; the next one comes only after
  a step with the force at or under the threshold, or after the contact ended. A ball dropped
  on a floor gives one impact when it lands, none while it lies there or sleeps, and one
  more when it is lifted and dropped again; a ball that bounces gives one per landing that is
  hard enough. A pair gives at most one impact per tick: a second rise in a later substep of
  the same tick adds its impulse to the first.
- **`force` depends on `physics.Settings.substeps`.** A hit is absorbed within one physics
  step, so its force is (impulse of that step) / (`core.Time.dt` / `substeps`): the same
  landing reads about `substeps` times higher with more substeps (tested: the same drop reads
  4 times the force with 4 substeps, within 5 %). Choose thresholds for the project's settings, and use `impulse`
  (which does not depend on the step length) to tell how hard a hit was. `force` is not the
  peak force of a real collision, which would depend on how stiff the parts are.
- **`impulse` is the tick's part of the hit.** A fast body is stopped within one physics
  step: its impact holds the whole m·Δv. A slow one that a step finds just short of the
  surface is braked in that step and stopped in the next. When the tick ends between the two
  (with one step a tick it does), the impact holds what its own tick took, and the rest of
  the hit, in the next tick, gives no second impact and is not added to the first. Measured
  (`tests/mechanics.rs`:
  a ball stopped dead by a wall, from 32 starting distances): at 1 m/s with the defaults and
  at 0.5 m/s with the workshop's settings all 32 impacts hold m·v; at 0.3 m/s with the
  defaults 7 of 32 hold less (down to 12.5 % of it); at 0.05 m/s with the workshop's
  settings 3 of 32 (down to 25 %); at 45° against a wall with friction 0.8, 4 of 32 hold
  95.5 % at 3 m/s with the defaults and none holds less at 0.8 m/s with the workshop's
  settings. In every case the impulse is the mass × the speed into the wall that the ball
  lost in the tick of the impact, within 1 %, and never more than the hit took. A system that
  has to weigh slow hits in full compares the body's velocity over the ticks around the
  impact (the game's `effect` plugin does: effect.md, "Impacts"); one that only has to tell a
  hard hit from a soft one can use `impulse` as it is. A hit whose steps all stay under the
  threshold is no impact at all: in the workshop one that closes at under 0.143 m/s
  (2 × 3.5 × 9.81 / 480) can go unreported (effect.md, "Known limits").
- **A resting body presses with its weight.** A threshold under m·g (or under what a stack
  or a motor presses with) is crossed once, when the load comes on, and never again while
  it stays. Keep thresholds above the loads that are not hits.
- **Who can hit.** One of the two bodies must be dynamic (rapier measures contact forces
  only where its solver works: not between fixed and kinematic bodies). Sensors report no
  impacts. Depth layers, category bits and
  joints with `contacts_enabled: false` apply as for contacts: no contact, no impact.
- **Order.** The impacts of a tick are sorted by `(a, b)`. The `impact` signals come after
  the tick's contact and sensor signals, in the order of the impacts, `a`'s copy first.
- **Tick-local.** The events are queued in `physics.step` (Tick 500) and cleared with the
  other events after PostTick; nothing is queued between ticks, and a method called between
  ticks queues none. A system that needs them later stores what it needs in a component or
  a resource.
- **No effect on the simulation.** The fields change no force: a scene with a threshold on
  every collider moves bit for bit like the same scene without (tested, 400 ticks with both
  sets of settings). They do change the state hash (the component itself, and the flags of
  the rapier collider).
- **Edits apply in place** (the collider is not rebuilt). The memory of "was above the
  threshold" is part of the rapier world, so a snapshot taken in the tick of an impact
  continues identically.
- **`signals: false` still mutes the contact signals** of a collider with a threshold.
  (Internally such a collider always asks rapier for collision events: rapier forgets that a
  pair was above its threshold only when it reports the end of the contact.)

Measured in `tests/impacts.rs` (a ball of mass m landing at speed v on a fixed floor without
bounce): `impulse` = m·(v + g·dt) within 1 %, and `force` between m·v and m·(v + g·dt) over
the length of one physics step, with the workshop's settings and with the defaults.

### Contacts are one step behind the poses

`physics.contacts` and the contact/sensor signals come from rapier's narrow phase, and rapier
runs collision detection at the **start** of its step, before the solver and the position
integration (`PhysicsPipeline::step`: user changes → broad + narrow phase → solve → integrate →
move colliders). So after tick N, `core.Transform2D` holds the poses at the end of tick N, while
the contact pairs (and the signals of tick N) were computed from the poses at the start of tick N,
the end of tick N − 1. A pair therefore first shows up in the step after the one that brought the
shapes together, and stays listed until a step starts with them apart: a body teleported away
between ticks is still in `physics.contacts` until the next tick. Rapier also keeps *speculative*
contacts, pairs closer than the prediction distance (`length_unit` × 0.02) or about to close within
the step at their current speed, so a fast body's pair can appear one step *before* its pose
touches (the solver then stops it at the surface).

This is rapier's step order, not an ordering problem of the gv systems (sync 490 → step 500 →
write-back 510 run in one tick, and queries between ticks never sync). Rerunning the narrow phase
after the integration would cost a second collision pass per tick and change the stored contacts
(and so the state hash), so it is not done. For agents: after `sim.step_until` sees a pose
condition (a falling body at `/pos/1 < y`), step once more before `physics.contacts`, or more when
the threshold lies above the resting height (the shapes are not touching yet). Tested by
`contacts_are_one_step_behind_the_poses` (tests/api.rs).

## API (`physics.*`)

All params are flat JSON objects with `deny_unknown_fields`; every error carries `data.hint`.
Queries (`raycast`, `query_point`, `query_aabb`, `query_circle`, `contacts`, `overlaps`, `body`,
`joint`, `stats`, `debug_shapes`) test bodies at their current poses (each collider is tested in entity order; ties
go to the smaller entity). Between ticks (agents, tools) they never sync or change state: they see
bodies as of the last sync/step. Inside a tick (scripts, game systems) they first apply pending
component edits, exactly like the mutating methods do, so what a script's query sees never
depends on whether an unrelated script made a mutating `physics.*` call earlier in the tick.
Read-only callers (`App::call_read_only`) never sync: they see the last synced state. (A
script's top-level chunk code has no world access at all, see scripting.md.)

| method | mutates | params (defaults) | result |
|---|---|---|---|
| `physics.raycast` | no | `origin`, `dir` (any non-zero finite length), `max_dist` (1000), `mask?` (category bits), `depth_layer?`, `exclude` ([]), `include_sensors` (false), `all` (false), `solid` (true) | `{hit: {entity, point, normal, distance, sensor} \| null, hits?: [...] by distance}` |
| `physics.query_point` | no | `point`, `mask?`, `depth_layer?`, `exclude`, `include_sensors` (true) | `{hits: [{entity, sensor, depth_layer?}], count}` |
| `physics.query_aabb` | no | `min`, `max`, `mask?`, `depth_layer?`, `exclude`, `include_sensors` (true), `exact` (true; false = bounding boxes only: the collider's world box, the `collider.aabb` of `physics.body`, against the query box) | `{hits, count}` |
| `physics.query_circle` | no | `center`, `radius` (≥ 0), `mask?`, `depth_layer?`, `layered_only` (false; needs `depth_layer`: leave out colliders on every layer), `exclude`, `include_sensors` (true) | `{hits: [{entity, distance (0 = centre inside), sensor, depth_layer?}] nearest first, count}` |
| `physics.snap_layer` | yes | `entity`, `to` \| `delta` (exactly one), `force` (false), `tolerance?` (m; default 2 × the solver's allowed penetration), `dry_run` (false) | `{entity, from (null = was on every layer), to, moved, blocked_by: [entity]}`; not moved when blocked (unless `force`), already there, or `dry_run` |
| `physics.apply_impulse` | yes | `entity`, `impulse` ([0,0], N·s world), `point?` (world; default COM), `angular_impulse?`; refused (`INVALID_PARAMS`, nothing changed) when the body's velocity would not be a finite number after it | `{entity, linvel, angvel}` |
| `physics.set_velocity` | yes | `entity`, `linvel?`, `angvel?` (at least one; every component ≤ 1e6 in magnitude) | `{entity, linvel, angvel}` |
| `physics.set_gravity` | yes | `gravity` (default world `[0, -9.81]`; components ≤ 1e6 in magnitude); wakes sleeping bodies | `{gravity, previous}` |
| `physics.settings` | yes | any `physics.Settings` field (omitted = unchanged), `reset` (false: start from rapier defaults); no field = read | `{settings, previous, changed, derived {prediction_distance, allowed_linear_error, max_corrective_velocity, contact_recycle_distance}}`; applied immediately (syncs) |
| `physics.joint_motor` | yes | `joint`, `target_vel?`, `target_pos?`, `stiffness?`, `damping?`, `max_force?`, `model?`, `remove` (false) — edits the motor inside the `physics.Joint` component (creating one with defaults) and applies it immediately; `UNSUPPORTED` for a fixed joint, a rope and a spring | same as `physics.joint` |
| `physics.joint` | no | `joint` | `{joint, kind, a, b, active, error, position, velocity, limits, motor, impulse {motor, limit}, load {force, torque, solved}, anchors_world, contacts_enabled}`; `kind` = `revolute` \| `prismatic` \| `fixed` \| `rope` \| `spring`; position = relative angle (revolute), translation along the axis (prismatic) or distance between the anchors (rope, with `limits` = `[0, length]`; spring, with `velocity` = the rate of that distance and no limits, motor or axis impulses); `load` = the force (N, world) and torque (N·m, about `anchors_world[1]`) the joint applied to `b` in the last tick it was solved in (Joint load, above) |
| `physics.contacts` | no | `entity?` (then it is always `a`), `include_sensors` (true), `limit` (256) | `{contacts: [{a, b, sensor, point, normal (a→b), impulse, points}], count, truncated}` |
| `physics.overlaps` | no | `entity?` (then it is always `a`), `min_depth?` (m; default `tolerance`), `limit` (256) | `{overlaps: [{a, b, depth}] deepest first, count, deepest, min_depth, tolerance (2 × the solver's allowed penetration), truncated}`: solid bodies stuck inside each other, measured on the shapes where they are now (not read from the solver). Only pairs that push each other apart count: same depth layer or one of them on every layer, categories that meet, no joint with `contacts_enabled: false` between them |
| `physics.body` | no | `entity` | kind, implicit, pos, angle, rot, linvel, angvel, sleeping, enabled, quarantined, quarantine_hint, mass, inertia, center_of_mass (world), local_center_of_mass, gravity_scale, damping, ccd, can_sleep, lock_rotation, depth_layer (null = every layer), collider {status ready\|pending\|error\|none, message, handle, sensor, aabb {min, max} (the tight world box, see World boxes), mass, asset {path, built_generation, current_generation, stale, hint} \| null}, mass_props, joints, handles |
| `physics.stats` | no (host) | — | rapier version, steps, dt, gravity, bodies (+ by kind), awake, sleeping, colliders, joints, contact_pairs, pending_colliders, collider_errors, joint_errors, quarantined [{entity, body, collider}], stale_colliders [{entity, asset}], rebuilt_from_components, rebuild {format, rapier, pending} \| null, settings, settings_pending, integration {applied, derived}, timing {step_ms {last, avg, max}, sync_ms, writeback_ms, signals} |
| `physics.debug_shapes` | no | `min?` + `max?` (region), `limit` (4096), `joints` (true) | `{shapes: [{entity, body, sleeping, sensor, outlines: [{type: "circle", center, radius, angle} \| {type: "polyline", points, closed}]}], joints: [{joint, kind, a, b, anchor_a, anchor_b, body_a, body_b}], count, truncated}` (world space; for the render debug overlay) |

`depth_layer` on a query keeps the colliders a body on that layer could touch: the ones on it
and the ones on every layer. Hits carry `depth_layer` only for colliders that have one.

`physics.snap_layer` counts as blockers the solid colliders **on the target layer** that the
body's collider penetrates by more than `tolerance` (compound shapes part by part, so a ball
inside a ring's hole is free). Not counted: sensors, colliders of a category that does not
interact with it, colliders on every layer (the body meets them where it is), and bodies joined
to it by a joint with `contacts_enabled: false`. `blocked_by` is in entity order. A blocked
snap changes nothing (the state hash is unchanged).

For Rust callers `gv_physics::layers` has the same checks without the API: `blockers`,
`overlap(a, b)` (one pair, whatever joins it and whatever its layers: for a caller that is about
to remove the joint between the two, like the game's pin locks and grips) and their `_at` forms,
which test a body at a pose to try instead of where it is (no sync, no state change). At a pose
to try, `blockers_at` counts the colliders on every layer as well: the body meets them where it
is, not where it would be put (the game seats parts on pins this way and must not seat one into
its bench). `blocker_depths_at` and `overlap_depth_at` give the depth with it (metres; `f32::MAX`
for a pair of shapes that has no depth, like polylines), for a caller that picks the best of
several poses: the game seats a gear at the turn where its teeth are clear of its neighbour's.
For a caller that moves bodies joined to others with contacts disabled (the game's bends,
joint.md "How it moves"): `overlap_depth_between(a, at_a, b, at_b)` is the depth with both
bodies at poses to try (whatever joins them and whatever their layers);
`deepest_point_between` the point of `a` that is deepest inside `b` and how deep (world,
metres; None when they are apart or the shapes have no contact query); `push_depth_between`
the same depth only where the two would collide (their layers meet and no joint between them
disables contacts), else 0; `point_distance_at(e, at, p)` how far a point is from a body's
collider at a pose (0 inside); `touching(e, gap)` the solid bodies `e`'s collider touches or
comes within `gap` m of where they are now and would push (layers that meet, category bits
that meet, no joint between them that disables contacts), each with the point of it closest
to `e` and the unit normal from `e` into it (`Touch`; entity order; measured on the shapes,
not read from the solver, whose last sub-step of a tick may have just pushed two pressing
bodies a hair apart: the game's hands, joint.md "How it moves"). `layers::Boxes` is a grid (5 cm cells) of the solid colliders'
world boxes, built once (`Boxes::new`), kept up with `put` for a body moved since, and asked
`near(e, at, margin)` for the bodies whose boxes meet a body's box at a pose (`refresh(st, e)`
brings one body's box up to date from the physics state, for the bodies `PhysicsRuntime.moves`
logged since; an empty cell is dropped): a few cells
instead of every collider, for many such questions in one tick (entity order, a body over
256 cells, like a floor, is near everything). `PhysicsState::weight_of(e)` is what gravity
pulls on: a dynamic body's mass times its gravity scale and its local centre of mass. None of
them changes state.
`circle_hits` lists the colliders within a radius of a point; `box_hits(center, half, rot,
depth)` the colliders a box would be inside by more than `depth` (exact penetration, same
filters, entity order), for the room a new box-shaped body needs: it may rest on what it touches
(the game spawns a block on the bench this way).
"Inside by more than `depth`" is either of two measures. The overlap depth (how far the two
would have to move apart, the contact query's) is not always the depth: for a box whose corner
comes down in the faceted round end of a rod it is a fraction of a millimetre with the corner
millimetres inside, and for a compound it is taken part by part. So a collider also counts when
it **reaches** deeper than `depth` (plus a micron) into the box: when the box without a rim of
that width still overlaps it (exact between flat-sided shapes; a round shape is left to its
depth, because the intersection test says "meets" up to 42 µm away from a capsule). A point
that far from every side of the box cannot leave it by less, so this never refuses what the
true depth would let be. Measured on a 24 mm box around a 10 mm strip with 16-facet ends
(`box_hits_never_let_a_box_millimetres_into_a_faceted_round_end`): of 114 549 places where the
box is 2 mm or more inside, the depth alone let it in at 298; with the reach, at none, and none
of 100 000 places where it at most rests on the strip is refused. `physics.overlaps`,
`snap_layer` and `layers::blockers` still go by the overlap depth alone (see Limits).

### World boxes

`physics.body` → `collider.aabb` is the axis-aligned world box of the collider where it is, as
tight as the shape allows at any rotation: the union of the parts' boxes for a compound
(`convex_parts`, an asset with several parts) and the box of the corners for a polyline. (parry's
own box of those two is their local box turned with the body, up to √2 times too wide; that is
what `aabb` reported before, agent-friction.md #21.) `physics.query_aabb {exact: false}` and
the region of `physics.debug_shapes` test this same box, so a collider is found by its box
exactly where `physics.body` says the box is.

`gv_physics::collider_box(&world, &collider, &at) -> Result<[[f32; 2]; 2], NoBox>` gives the
same box `[[min x, min y], [max x, max y]]` for a `Collider` value that is not in the physics
world, with its entity at the `Transform2D` `at` (the collider's `offset` and `rotation`
applied): the room a prefab's collider would take, before it is spawned. It builds the shape
like a spawn does and touches no simulation state (the state hash is unchanged). For a
collider-only (fixed) body spawned at `at` the two boxes are equal bit for bit, for every
shape kind (tested at 9 angles with and without a collider offset and rotation); for a body
that moved, to rounding (its angle went through the solver). `NoBox::Loading` = the shape's
asset is still loading (it has been requested; ask again once it is there), `NoBox::Invalid` =
the shape cannot be built (the message a collider error would carry; a radius or half
extent that is not above zero is such a shape, also in a `Collider` made in Rust, which no
JSON validator has seen), the pose or the collider's offset is not finite, or the box is not.
It never panics, and it never answers with a box whose min is above its max.

Coarse checks for a layout editor (the game's stasis mode, [editor.md](editor.md)):
`box_outline_at(e, at)` is a body's bounding **outline** — its collider's local bounding box
turned with the body, cut to the shape's axis-aligned world box (part by part for a compound,
corner by corner for a polyline) —
so a round part's outline does not grow as it turns and a turned bar's stays slim (convex, 3 to
8 corners). `box_blocker_depths_at` is `blocker_depths_at` with outlines (the same layer, group,
sensor and joint rules); `box_depth(a, b)` is the overlap of two convex polygons along their
separating axes and `box_overlap_area(a, b)` the area they share (it keeps growing on the way
in after the depth stops: a bar going into a wheel). Plain f32 arithmetic, no state change.

For many checks in one edit (an editor drag of a machine checks each of its bodies at each
sample of the way): `blocker_depths_among(e, at, layer, tolerance, among)` and
`box_blocker_depths_among` are the two `_at` forms against the bodies of `among` only (sorted),
the same answer when `among` holds every body whose box meets the box of `e`'s collider at `at`
(an outline lies within its collider's box), as `Boxes::near` gives them; `Boxes::leave_out(e)`
takes a body out of the grid (the bodies that move together, which a move never counts). Each
check then costs what is near the body, not the world, and the bodies joined to it are found
from its own joints, not by walking every joint. The game's sliding move of a machine of 1 024
welded blocks by 0.3 m went from 4.9 s to 0.13 s a call this way (test profile), and costs what
it moves (256 blocks: 24 ms).

`copy_blockers_at(e, at, layer, tolerance)` is what a **copy** of `e`'s collider at pose `at`
on `layer` would be inside by more than `tolerance`, with how deep (entity order): every solid
collider whose category bits meet its own and whose layer meets `layer` (colliders on every
layer count), `e` itself where it is included, and **none left out for a joint**: a copy is
joined to nothing yet, so a body jointed to the original with contacts disabled (a part on its
axle, a welded neighbour) counts. A pair of shapes without a depth (polylines) that intersects
counts as `f32::MAX`. The game's `machine.copy` checks the room of every body of a copy with
it.

Error codes: `INVALID_PARAMS` (bad/unknown fields, zero `dir`, `min > max`, `mask: 0`, nothing to
change, `to` and `delta` both or neither, a layer out of the i32 range, `layered_only` without `depth_layer`, gravity or velocity above 1e6, an impulse that overflows the body's velocity, invalid settings: `data.field` names the field, `data.current` shows the current settings), `NOT_FOUND` (dead entity), `BAD_STATE` (entity without a body, body not created yet,
impulse on a non-dynamic body, velocity on fixed/kinematic_position, entity without
`physics.Joint`, `snap_layer {delta}` on a body without a depth layer), `UNSUPPORTED` (motor on a fixed joint, a rope or a spring).

## Determinism

- rapier `enhanced-determinism`: libm math (no platform libm, no FMA differences), no
  parallelism. rapier 0.36 solves large batches of contacts and joints four at a time
  (`wide::f32x4`: NEON instructions natively, plain f32 in wasm); every lane is IEEE
  arithmetic, and `tests/joint_load.rs` pins the state hash of a scene on the wide joint rows
  (`bc9844ff4245ba33`, natively and under wasm/node). gv_physics itself uses no trig in
  simulation code (angles go through rapier's `Rot2`); the debug-outline code is not simulation.
- Joint loads are computed from rapier's impulses with f32 `+ - * /` only, in entity order.
- Everything is iterated in sorted order: candidate entities are sorted, bodies/joints live in
  `BTreeMap<Entity, _>` (looked up in sorted entity order), rapier objects are created in
  entity order. No `HashMap` anywhere.
- Raw rapier collision events are re-sorted canonically before becoming signals.
- The step uses the fixed `core.Time.dt` (invalid dt → step skipped with an error log).
- All sync bookkeeping (last applied component values, last written poses/velocities, colliders
  removed since the last step) is serialized, so a snapshot taken between an external write and
  the next tick continues identically.
- Asset colliders: IO completion must not change the simulation. Assets are requested with
  `Priority::Critical`; the loading gate holds ticks while `Assets::sim_pending() > 0`, and
  batches end at a tick that started a load (see Integration). Failed assets never hold it.
- Golden test: `tests/determinism.rs` runs a demo (box stack, motorized gear pair meshing through
  12 tapered teeth from asset colliders — one inserted as `Collider2D`, one as cooked `.gvcol`
  bytes —, motorized slider-crank (revolute+prismatic loop), elevator servoed past its prismatic
  limit, a convex_parts washer with a hole that one ball falls THROUGH while another rests on it,
  a captive ball inside a falling closed ring, a sensor, a kinematic pusher, plus scripted
  despawns, a teleport, a joint break, a gravity change, an impulse and a motor reversal) for 360
  ticks; the state hash (components + rapier world + folded signal log) is `9771fabd3a0f7323`
  natively and under wasm/node.
- Impacts: rapier reports contact forces in its own order of pairs; they are mapped to
  entities, turned to point from the lower entity to the higher one and sorted by the entity
  pair before they become events and signals. Points, forces and impulses are f32 `+ - * /`
  over rapier's contact data (the normal of several contacts is normalized with one
  correctly rounded square root). `tests/impacts.rs` pins the hash of a busy scene with a
  threshold on every collider, the recorded impacts and signals included
  (`7996a9c857fe29f0`), and `tests/spring.rs` that of a scene of springs (`63dc6137bc62e391`),
  both natively and under wasm/node.
- Joint loads and impacts as numbers: `tests/mechanics.rs` hashes the f32 bits of everything
  each of its 17 scenes measures (one golden per scene; the impulses of impacts by tick are
  `81f72e18873c8622`), and `tests/state.rs` pins the state hash of a scripted scene with
  welds, a motorized hinge, a rope, springs, thresholds and sleeping bodies, the log of its
  impacts included (`00d0e962ffd79356` with the workshop's settings, `999288fa2880e168` with
  the defaults). Natively and under wasm/node.
- Substeps: the kinematic share per substep is computed with rapier's own (libm) rotation
  maths; the signals of all substeps are delivered in the canonical pair order, in step order
  within a pair.
  `tests/stability.rs` replays a scene with 4 substeps from a snapshot to the same hash.
- Depth layers: the pair filter reads only the two colliders' `user_data`; `snap_layer` tests
  blockers in entity order with parry's exact contact query. `tests/layers.rs` replays a scene
  with scripted layer changes from scratch, from a snapshot and in a fresh app to the same hash.

## Showcase

The `core` package's start scene `core:/scenes/sandbox.scene.json` (the game binary boots the
workshop instead, see [workshop.md](workshop.md)) is a working machine made of cooked SolidCraft
part prefabs (`core:/prefabs/parts/*`, see cooking.md) and joints. Screenshots are in
[render.md](render.md#the-start-scene-mechanical-showcase). Lengths below are in mm, with world
y up.

- **Settings.** `"resources": {"physics.Settings": {"length_unit": 0.05,
  "num_solver_iterations": 8}}`. The parts are a few centimetres across. With the default
  `length_unit` 1, the contact tolerances are larger than the 4 mm teeth (see the table above).
- **Frame.** `frame` is a fixed body at the origin with no collider. Every joint to it puts its
  `anchor_a` at the axle's world position.
- **Gear train:**
  - `motor` is a revolute joint from the frame to the brass `spur_gear_z12` pinion at (−84, 120).
    Its motor is force-model, `target_vel` 6 rad/s, `max_force` 0.2, `damping` 0.05.
  - `crank_gear_axle` is a free revolute joint from the frame to the `spur_gear_z32` at (−40, 120).
  - The centre distance is 44 mm = m·(12+32)/2 with m = 2.
  - The gears touch only through their involute asset colliders, on layer 2 with mask 2. The
    pinion starts rotated by π/12 (half a tooth pitch), so one of its teeth sits in a tooth gap
    of the z32.
- **Slider-crank:**
  - A `crank_arm` is welded (`fixed` joint) to the z32 at its axle. The crank radius is 40 mm.
  - A `perforated_beam_11` con-rod (100 mm between its end holes) is pinned to the crank by
    `crank_pin` and to the slider by `wrist_pin`.
  - The `perforated_beam_5` slider runs on the prismatic `slider_rail` (axis x, y = 120). Its
    limits are ±50 mm around x = 60, so they never engage over the 80 mm stroke (x 20..100).
  - The linkage parts are on layer 4 with mask 0: they collide with nothing, and the joints
    carry them.
- **Script.** `core:/scripts/motor_reverser.lua` sits on the `motor` joint entity. It reverses
  the motor through `gv.call("physics.joint_motor", …)` every 240 ticks. It also signals `hum`
  every 60 ticks and `reverse` on each reversal, which the joint's `audio.Emitter` plays.
- **Loose parts.** A z20 `spur_gear`, a z12 and three perforated beams are dropped from
  6–20 cm onto the `bench`, a fixed cuboid with friction 0.8 between two stops. They are on
  layer 1, separate from the machine, with damping overrides so they settle.

**Verified by `cargo test -p gravivarg --test showcase`.** This native test drives a paused
nogpu engine with the repo packages and the sandbox plugin through `sim.step`. It reads state
with `physics.body`, `physics.joint`, `physics.stats` and `entity.get`. It checks:

- the scene's settings are applied (`length_unit` 0.05, 8 iterations), with no collider or
  joint errors;
- on every tick of 1200:
  - joint anchors stay < 1 mm apart, and the axles drift < 0.5 mm;
  - no part moves faster than 1 m/s (no explosion);
  - the slider stays on its rail (|y − 120| < 0.5) and inside its stroke ± 2;
- in each 4 s motor phase, from 30 ticks after a reversal until 10 ticks before the next:
  - the pinion averages the commanded ±6 rad/s within 10 %;
  - −Δgear/Δpinion = 12/32 within 1 % (no tooth skipping);
  - the gear counter-rotates;
- the slider covers the full stroke (both ends within 2 mm) and turns around ≥ 8 times;
- the script reversed the motor 5 times;
- the loose parts rest on the bench between the stops (no tunnelling);
- two runs, and a snapshot restored mid-run, give identical hashes.

A trace (`-- --ignored --nocapture showcase_trace`, one sample every 30 ticks) shows:

- **Phase averages:** the pinion at ±6 rad/s and the gear at ∓2.25 rad/s (6 × 12/32).
- **Instantaneous scatter:** tooth impacts spread single samples to 4.6–6.9 rad/s for the
  pinion and 1.3–2.7 rad/s for the gear.
- **Joint anchors:** 0.08–0.15 mm apart.
- **Axle drift:** below 0.08 mm, peaking at the reversals.
- **Slider:** between x 20.2 and 100 mm.

**Game hashes.** These are nogpu runs of the game binary with no input, natively
(`cargo run -p gravivarg -- ARGS`) and as wasm under node
(`node target/wasm32-unknown-emscripten/web-dev/gravivarg.js ARGS`), which agree:

| ARGS | `--ticks=600` | `--ticks=1200` |
|---|---|---|
| `--scene=core:/scenes/sandbox.scene.json --mode=nogpu --ticks=N --print-hash` (this showcase) | `35190131dc6c1745` | `1a82e2205b8ce71c` |
| `--mode=nogpu --ticks=N --print-hash` (the game's default scene, the workshop) | `ecd45cb717923e76` | `2e12ffaa00c6df55` |

They change whenever the scene, the cooked parts, the scripts or the simulation change, and
when state is added: the game's `body` plugin (a `body.Body` on every part, the
`body.Materials` table; body.md) changed all four without changing a motion, and so did the
impact thresholds of the bodies and the effect names of the materials (effect.md,
"Determinism": the motion and collider digests of these four runs are bit-equal before and
after). The workshop's two changed once more when `build.Fastener` got four more kinds
(stage 4 of ADR 0009: its layout fingerprint is saved next to the column, and the start scene
holds a rope part); with the old fingerprint put back into the saved bytes they are the
`c332d937055045d3` and `9a383b3961539e48` of before, and the showcase, which holds no
fastener, kept its two. They changed again in stage 7 (from `e088bc4fc1fcad92` and
`10f10ee10536b841`): the start scene's shelf holds the core kit (the torch, the screwdriver,
three rods, four screws, two bolts and two nuts) and the world took the `tool.Kit`; the
showcase holds no tool and kept its two. Stage 7's review changed the workshop's two once more
(from `0309e6f0a56ea230` and `f260422a4cbeaa87`): the kit's table, which the `tool.Kit` holds,
gave the torch's load a point (its jaw) and the screwdriver's verbs an effect; no motion
changed (body_state's rover digests). The workshop's are asserted by
`the_start_scene_runs_to_the_hashes_the_documents_print` (apps/gravivarg/tests/workshop.rs,
natively and in wasm); the showcase's are recorded here only; the engine e2e goldens use no
packages.

## Performance

`tests/perf.rs` (ignored; run with `-- --ignored --nocapture`): 500 dynamic bodies (boxes,
circles, triangles) dropped into a walled bin, 600 ticks at 60 Hz, ~1035 contact pairs at rest.
Measured on an Apple Silicon dev machine that was busy with other builds (numbers are noisy;
treat them as upper bounds).

| build | step avg (all awake) | step p95 | step avg (sleeping allowed) | sync | write-back | raycast | query_aabb | snapshot 650 KiB save / restore |
|---|---|---|---|---|---|---|---|---|
| native release | 0.45 ms | 1.4 ms | 0.20 ms | 0.04–0.06 ms | 0.02 ms | 35 µs | 26 µs | 8 / 17 ms |
| native dev (gv_core, gv_physics opt-level 2; deps 3) | 0.40 ms | 0.87 ms | 0.22 ms | 0.04–0.06 ms | 0.02 ms | 35 µs | 13 µs | 6.8 / 15 ms |
| native dev before that (gv_physics at 0) | 0.62 ms | 2.1 ms | 0.72 ms | 0.7–1.5 ms | 0.1–0.25 ms | 160 µs | 112 µs | 47 / 194 ms |
| wasm32 release (node) | 3.4 ms | 12 ms | 1.6 ms | 0.26 ms (no-op 0.05 ms) | 0.06 ms | 204 µs | 89 µs | 191 / 121 ms |

Notes: the `dev` profile builds gv_core and gv_physics at opt-level 2 (rapier and the other
dependencies at 3) because their generic serde/postcard/rapier code ran at opt-level 0 before:
sync/write-back and snapshots dominated (agent-friction #19). Opt-levels do not change results. Queries are brute force over all colliders
(≈ 0.07 µs per collider natively in release); fine for agent queries and dozens of script queries
per tick, not for thousands. Snapshots are ≈ 1.3 KiB per body.

### What joint loads and impacts cost

Both are measured as an A/B of the same simulation, bit for bit, in the native dev profile
(`tests/perf.rs` → `perf_joint_sampling`, and `apps/gravivarg/tests/perf.rs` for the game's
scenes; ignored tests, run alone with `--test-threads=1`). The fastest of 9 interleaved runs of
each side is compared; a control pair of two equal sides differs by up to ±1 %.

**Joint loads.** The step reads the joints of bodies that are awake, once per physics step,
and, in a tick in which at least one joint was solved, goes over all joints once to store the
result. 1000 bodies, each on one joint to a fixed wall, against the same rapier joints
unknown to gv_physics:

| 1000 joints | step without | measuring the loads adds |
|---|---|---|
| workshop settings (8 substeps), welds, all awake | 3.05 ms | 1.1–1.8 % (34–56 ns per joint per tick) |
| workshop settings, hinges / springs, all awake | 2.78 / 2.18 ms | 0.7–2.2 % / 0.7–1.4 % |
| workshop settings, welds, all asleep | 0.167 ms | nothing measurable (−0.7 to +0.8 %) |
| workshop settings, 990 welds asleep, 10 awake | 0.252 ms | 4.0 % (0.010 ms a tick) |
| defaults (1 step), welds / hinges / springs, all awake | 0.37 / 0.35 / 0.38 ms | 4.5–6.6 % / 3.9–12 % (noisy) / 4.6–7.6 % (17–21 ns per joint per tick) |
| defaults, welds, all asleep | 0.021 ms | nothing measurable (−0.6 to +0.6 %) |
| defaults, 990 welds asleep, 10 awake | 0.031 ms | 30 % (0.009 ms a tick) |

A world at rest used to pay for every joint in every physics step (+56 % of the step with the
workshop's settings, +179 % with the defaults, in this same test); now it pays nothing, and
the test `sleeping_joints_cost_under_5_percent_of_the_step` holds it there. What is left is
the pass over all joints in a tick with any joint solved: about 10 ns per joint per tick,
which shows as a large share only of a step that is itself nearly free (the last row).
rapier's part of the work (the anchor noted when the impulses are written back) is in both
sides of that A/B; measured on its own it is 0.5–1.7 % of the workshop step for 1000 awake
joints (13–40 ns per joint per tick), about 1 % with the defaults, and nothing for a joint
that sleeps. In the game: the rover on the marble pile (120 bodies, 13 joints, 192 contact
pairs; step 0.60 ms) shows no difference beyond the noise (−0.7 % against a control at
−0.6 %); a workshop at its part limit holding 85 ropes (935 joints) pays 0.9 % of a 3.05 ms
step while they fall (control +0.3 %) and nothing once they sleep.

**Impacts.** A collider without `impact_threshold` costs nothing. One with a threshold makes
rapier add up the force of every pair it touches in every physics step. On the rover scene
(step 0.61 ms), with a threshold on every one of its 120 colliders:

| thresholds on every collider | the step costs |
|---|---|
| 1e18 N (never reached, no impact) | +4.8 % |
| 0.5 N (7 impacts in 120 ticks), with `impact_signal` / events only | +5.1 % / +4.4 % |
| 1e-6 N (every touching pair rises above it: 2023 impacts in 120 ticks) | +10.9 % |

So the price is paid per touching pair that has a threshold, whether or not anything hits,
and about doubles when every pair reports. Give thresholds to the parts that need to hear of
hits (the pair takes the lower of its two), not to every collider of a scene.

The game does give one to every dynamic body since its `effect` plugin (a part that hits
something is heard): there the step costs about 5 % more (+3.0 to +6.8 % on the rover scene
and +4.6 to +5.4 % with 85 ropes falling, by the medians of five runs;
`perf_the_thresholds_of_the_bodies` in the game's tests/perf.rs asserts it stays under 8 %;
effect.md, "Cost"; agent-friction.md 79 proposes the fix in the vendored rapier).

## Tests

| command | what |
|---|---|
| `cargo test -p gv_physics` | 4 primitive tests (`tests/primitives.rs`: `sync_written` brings in a teleport and a joint edit as `sync_world` would, so a whole sync after it changes nothing, and is a whole sync when another column was written or there is no `agreement`; a reader of `Moves` is told what moved since, nothing at rest, and a restore starts another log; `copy_blockers_at` names the original, a body jointed to it, the layers that meet and the depth, not sensors; a world at rest leaves the `physics.Velocity` column alone) + 43 API/behaviour tests (`tests/api.rs`) + 25 depth-layer tests (`tests/layers.rs`) + 11 stability tests (`tests/stability.rs`: soft CCD stops a fast body at a moving one and ignores what the body does not touch, substeps run that many steps and move kinematic bodies evenly, signals of every substep, contact frequency against sag, solid asset colliders, `physics.overlaps`, validation, snapshot continuation with substeps, a top speed slows only what is faster and keeps direction and spin) + 8 determinism tests (`tests/determinism.rs`) + 20 joint-load tests (`tests/joint_load.rs`: the analytic loads of the table in Joint load on rapier's scalar rows and, with 70 joints of a kind, on its wide ones; both body orders, fixed and kinematic supports; sleeping keeps the last load; a world asleep is not read, also restored and with a joint added, and waking one beam reads one weld; snapshot continuation with the same hash and loads; signs; a blow; no non-finite load; a golden hash of the wide rows) + 13 impact tests (`tests/impacts.rs`, with the workshop's settings and the defaults: one impact per landing with its force and impulse, none at rest or asleep, one more after a lift; force against substeps; every bounce above the threshold and no other; the lower threshold of a pair; edits in place; a scene with thresholds everywhere moves bit for bit like the one without; colliders with `signals: false`; the signal only to colliders that asked; tick-local queues; order by entity pair; snapshot continuation across an impact; a golden hash; hostile thresholds) + 13 spring tests (`tests/spring.rs`: the table under Joint kinds; a spring without gains applies nothing and one switched off reads no load; a swing is damped by the solver passes a turn has; edits in place; the API read-outs and the refused motor; hostile values; snapshot continuation; a golden hash) + 6 world-box tests (`tests/boxes.rs`: `collider_box` against `physics.body` and against the shape's own bounds for every shape kind at 9 angles; moving bodies; a turned compound; every `NoBox` case; a size under zero has no box and no collider; `query_aabb {exact: false}` and the `debug_shapes` region use the reported box) + 17 mechanics tests (`tests/mechanics.rs`: joint loads and impacts against statics and one-line dynamics in scenes where nothing is centred, with four sets of solver settings: welds at an angle, a chain of welds, free fall, a pendulum, 70 welds between moving bodies, sliders on their stops, ropes at an angle and slack, motors against friction, a spring between two bodies, impacts of one and of two moving bodies and over several contact points, the impulse of an impact's tick; every scene's measured bits are a golden hash) + 18 state tests (`tests/state.rs`: one golden hash of a scripted scene that uses loads, impacts and springs; restore-then-step from every tick; edits between ticks; ten joint edits followed by a sync and no step, saved, restored into the same app, a fresh one and through the JSON image, 40 ticks each; a world restored after such a sync steps on for 1500 ticks; format 5 and format 6 are one encoding each; a load through the life of its joint; a format-4 world and a damaged one; a foreign world's gravity out of range; no impact on waking; extreme values leave nothing non-finite and no joint solved unread; `collider_box` with hostile values; wide joint rows across the 64-joint boundary; spawn order; scenes without thresholds and springs move as before them) + 3 loading tests (`tests/loading.rs`: a corrupt `.gvcol` gives collider status `error` and never holds the gate; `[entity.spawn, sim.step]` in one batch has the collider from the first tick, also for a file created after mounting; `collider_box` waits for its asset) + 6 unit tests (decode cache, payload pin, pending-edits pin, layer bits, two on box overlap depth) |
| `cargo wtest -p gv_physics` | the same under wasm32/node; the golden hashes must match |
| `cargo test -p gv_physics --test perf --release -- --ignored --nocapture --test-threads=1` | perf numbers above (without `--release`: the dev-profile numbers of the joint loads) |
| `cargo test -p gravivarg --test perf -- --ignored --nocapture --test-threads=1` | what joint loads and impacts cost in the game's scenes (see Performance) |
| `cargo test -p gravivarg --test showcase` | the start scene as a machine over 1200 ticks (see Showcase); native only |

Covered: documented defaults of minimal JSON, component validation, rest/sleep, teleport via
`entity.patch` on `core.Transform2D`, non-finite transforms, Velocity read/write, MassProps
replace/add/centre, collider edits (rebuild + mass), component removal / despawn, removed
Transform2D, kinematic bodies, gravity scale, lock rotation, layers/masks, continuous rotation,
contact and sensor signals to both entities (incl. kinematic bodies in sensors, `signals: false`,
`removed` on despawn), every query with filters, impulses/velocities/gravity, joints with motors,
servo, limits and breaking, a rope joint that holds at its length, goes slack closer and winds in
when its length is written, joint errors that heal, asset colliders that fail then heal (and keep
their hole), impacts and springs (their own test files, above), tight world boxes,
contacts/debug outlines, stats/perf counters, every API error code with a hint,
method registration/schemas; snapshot restore mid-run (same app and fresh app) is byte-exact,
pending external edits survive a snapshot, full JSON export/import is exact, compact JSON import
rebuilds from components, a foreign-format world is rebuilt and reported (Velocity kept, re-export
before the rebuild keeps the foreign envelope). Robustness: degenerate polygons and asset parts
(no panic, no leaked body), orphan rapier bodies swept, a MassProps edit on a resting body acts,
extreme values rejected, quarantine reported and recovered, every suggested `sim.step` call is
valid, `signals: false` on collider rebuild/removal, Velocity zeroed for fixed bodies, huge
direction vectors, stale asset colliders after a reload, in-tick queries independent of
unrelated calls, one decoded copy per asset. Depth layers (`tests/layers.rs`): contacts only
within a layer (resting, head-on, CCD), bodies without a layer touching every layer, pins and
welds across layers (and falling once the weld is removed), snapping by `to`/`delta`, blocked
snaps with their blockers, `dry_run`/`force`/`tolerance`, what never blocks (sensors, other
categories, omnipresent bodies, contact-free joints; omnipresent bodies do block a pose to
try), compound shapes with holes, sleeping
bodies waking when their support or they themselves change layer, landing on a sleeping body,
component add/change/remove and collider rebuilds, asset colliders built late, sensors per
layer, every query's `depth_layer` filter and `query_circle` distances, snapshot restore and
compact import, every error with a hint.

## Known limits

- No z-slab filtering: `Collider2D.z_range` is ignored; put parts on different depth planes with
  `physics.DepthLayer`.
- A depth layer belongs to the whole body (one collider per entity): a part cannot span two
  layers. Build it from two entities welded by a fixed joint.
- `physics.snap_layer` tests the pose at the time of the call. Shape pairs without an exact
  contact query (polylines) block on any intersection, whatever the tolerance.
- The overlap depth of `physics.overlaps`, `physics.snap_layer` and `layers::blockers` is the
  contact query's, part by part for a compound: it can be far under the real depth where a
  corner sits in a finely faceted round end or across a seam of parts (a block 1 mm inside a
  rod's end was listed with no overlap before the tick and 0.98 mm after it). `box_hits` (the
  room of a new box) has a second measure for it; a depth of the whole body for arbitrary
  shape pairs would need the union of the parts (clipping, or sampling) and is not there.
- Asset hot reload: a replaced asset (new generation) does not rebuild existing colliders; they
  are reported stale (`physics.body.collider.asset.stale`, `physics.stats.stale_colliders`).
  Remove the collider, step a tick and set it again (or respawn) to pick it up. Pending assets are
  picked up automatically; failed ones once gv_assets retries them (file changed, `assets.reload`).
- Queries are brute force (deterministic, always current) — no broad-phase acceleration yet.
- Between ticks, queries and read-only methods do not see component edits until the next sync
  (`sim.step` or a mutating `physics.*` call; the game's `build.*` calls sync what they
  change); inside a tick they sync first (see API). A sync puts new bodies into rapier in
  entity order, so when it happens matters once entity indices are reused: two runs that
  differ only by a sync between two spawns can give the bodies their handles in another order
  (other state hashes; agent-friction.md #37).
- Joint loads (`physics.joint` → `load`): what they do not tell is listed under Joint load
  (position-correction spikes, only the last of several solver iterations, sleeping joints).
- Only impulse joints (no multibody joints), no rigid distance joint (a `rope` holds a maximum
  distance, a `spring` pulls towards one), no one-way platforms or contact modification hooks,
  no character controller.
- Impacts: `force` is an impulse over one physics step, so it scales with
  `physics.Settings.substeps` and is not a real peak force; a pair reports at most one impact
  per tick; `impulse` is the part of the hit that fell into the impact's tick, so a slow hit
  that rapier spreads over two ticks reads short (down to 12.5 % measured; to carry the rest
  over, the impact of a tick would have to be kept in the state until the next); a threshold
  under a resting load is crossed once and then stays quiet (Impacts).
- Springs lose amplitude to the integration (a turn of N solver passes keeps exp(−2π²/N):
  9 % lost at 215 passes a turn, 31 % at 54, about 23 % at the 75 of the workshop's swing,
  measured under Joint kinds); they have no limits and no break force of their own.
- Only the integration parameters listed in `physics.Settings` are exposed; the contact
  damping ratio, prediction distance and the other tolerances follow `length_unit` (rapier's
  normalized defaults).
- `substeps` stops at 8 and multiplies the step time. A body faster than
  `soft_ccd` × `substeps` per tick can still pass through a thin moving body.
- A compact JSON import (`physics.World` = `"<opaque>"`) keeps the importing engine's world only
  when it is exactly the exported one (the image's `opaque` hash); otherwise `physics.World`
  starts from Default and is rebuilt from components: bodies keep their pose, but only bodies
  with a `physics.Velocity` component keep their velocity (the others restart at rest);
  contacts, joint warm-start, sleeping state and a non-default gravity are lost. A world written
  by another rapier version / format is rebuilt the same way (gravity kept). Both are reported in
  the restore `notes` (`snapshot.load`/`snapshot.import` replies, `save.load`'s LoadReport), in
  `physics.stats.rebuild` and as log warnings.
- `max_force` cannot be reset to "unlimited" through `physics.joint_motor` (write the component).
- CCD and joints: rapier's CCD sweep ignores `contacts_enabled: false`, so a `ccd: true` body is
  stopped by a body it is jointed to when it moves into it fast (the other body is taken at its
  end-of-step pose). Do not make a body a bullet while it carries another one through a joint
  (the workshop hand is a bullet only while it holds nothing; agent-friction.md #20). `soft_ccd`
  has no such problem: use it for jointed parts.
- A chain of revolute joints is not a rope: it stretches under loads much heavier than its links
  (solver under-convergence, not joint softness; more iterations help little). Use a `rope`
  joint for a length that must hold.
- Nothing limits how many bodies are spawned inside each other (`entity.spawn`, `scene.spawn`):
  the step time grows with the number of overlapping pairs (60 gear prefabs on one spot in the
  workshop: 1.7 s a tick in the dev build), and 300 of them on one spot end a debug build's
  tick in a rapier assertion (`solver_contact_graph.rs:80`: more than 4 million contact
  manifolds in one solver bucket; caught: the simulation pauses with `sim.status.last_panic`,
  `snapshot.load` recovers). Check for room first (`physics.query_circle`), or use the game's
  `build.spawn`, which does (agent-friction.md #36).

## Integration (other subsystems)

- gv_engine: calls `app.prefetch()` (which runs `prefetch_collider_assets`) after loading a
  scene and every frame before the loading-gate check, and does not tick while
  `Assets::sim_pending() > 0`.
- gv_render: draw the physics debug overlay from `physics.debug_shapes` (world-space circles and
  polylines, joint anchor lines), e.g. once per frame while the overlay is on.
- gv_script: contact/sensor signals arrive at PostTick; scripts may call every `physics.*`
  method except `physics.stats` (`host`: wall-clock step timings and counters that a restore
  resets); mutating ones apply immediately, and queries see every component edit made earlier in
  the tick.
- gv_core: a compact JSON import resets an `"<opaque>"` resource to its default (gravity
  included) unless the importing engine holds exactly the exported value; `post_restore` adds a
  restore note (`World::note_restore`) whenever bodies are rebuilt from components.
