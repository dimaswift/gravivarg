# ADR 0009: Core entities: bodies, machines, joints, effects, tools, power

Status: **accepted / implemented** (accepted 2026-12-09 after a review by four critics
against the code, §11; built in the nine stages of §9, done 2026-12-17). The system docs are
the reference for what the code does (`docs/systems/<name>.md`); this record stays as the
reasoning and the history.

**As built, in sum** (where the build differs from the design below, and why; each section's
"As built" notes have the details):

- [§2 Body and material](#2-body-and-material-body-plugin) → [body.md](../systems/body.md).
  As designed, plus `body.Body.impact_threshold` (stage 2: a hit is heard by its weight) and a
  `body.Destroy` mark announced and removed in PostTick (890, 910), so a destruction is state
  between ticks. `body.copy` came with machines (stage 5), sharing their capture. The bodies
  changed no motion (kinds_v0.json) but every workshop hash.
- [§3 Connectors](#3-connectors-joints-and-stress-joint-plugin-on-top-of-physicsjoint) →
  [joint.md](../systems/joint.md). The vocabulary is `build.Fastener.kind` (seven kinds: screw,
  weld, bolt, slide, spring, a rope's link and a dock) beside the pins, and `build.BoardPoint` for a slide or spring held to the board (one
  component more than designed). `joint.Stress` carries two more fields (`quiet`, a hinge's
  `joint`) for the rule against false breaks, and `joint.Bending` beside it; a bend turns
  what hangs on the connector in the same tick (not left to the solver, which pushed parts
  into each other), and since stage 7 C it is paid by the work of weights, springs and hands,
  not only downhill. A weld made with `strength` gives at half its break torque.
- [§4 Effect](#4-effect-effect-plugin-sprites-in-gv_rendergv_gfx-loops-in-gv_audio) →
  [effect.md](../systems/effect.md). The impact system weighs the whole hit
  (`effect.motion` remembers how the bodies moved), which costs the effect systems 1.2 % of
  the tick against a 1 % budget (§10). Particles are records drawn in closed form, never
  state; `effect.Stream` is the one component. 27 effects ship.
- [§5 Machine](#5-machine-machine-plugin) → [machine.md](../systems/machine.md). A machine
  is the `bound` set, and `bound` no longer goes through the ground (two machines welded to
  the bench stay two). A pass of the tracker is the whole world's but runs only in a tick that
  binds or unbinds; at rest nothing runs. Riders (a wire with both plugs in a machine's
  sockets) go with it; a save writes a machine kind into a folder package (not a browser
  bundle: §10).
- [§6 Tool](#6-tool-tool-plugin) → [tool.md](../systems/tool.md). Tools are rows of
  `tables/tools.json` (verbs as data), not code; `tool.Tool` has `left` and `on` more, and
  `tool.Steady` holds a tool `tool.use` works so the quick start works in the game's gravity.
  The old welder and screw items are retired; the editor's tools became edit modes
  (`editor.mode`), so "tool" means one thing.
- [§7 Docks, senses and power](#7-docks-senses-and-power-dock-sense-power-plugins) →
  [dock.md](../systems/dock.md), [sense.md](../systems/sense.md),
  [power.md](../systems/power.md). As designed, with one bus a net (Millman), the nets
  derived and kept as runtime, and `power.book` after the step solving again so that energy
  is never created (two solves a tick when lit). One motor a net is exact; several see each
  other's back-EMF a tick late. The devices are rootless machine kinds (files, no Rust).
- [§8 The use cases](#8-the-use-cases-composed): all five are built cold by an agent through
  gv-mcp, one program each ([agent.md](../systems/agent.md#building-the-five-use-cases),
  `tools/agent/workshop_e2e.py`, the same hashes natively, under node and headless), and a
  machine of all of them is copied, saved and spawned running.
- [§9 Stages](#9-stages-each-tests-natively-and-in-wasm-docs-cargo-xtask-check-a-commit): done,
  in 41 commits after this record's (b16f063), review fixes and test repairs included;
  [§10 Costs](#10-costs-accepted) are the measured ones (December 2026);
  [§11](#11-what-the-review-changed) stays as the review record.

The premise of the game is that everything a player touches is **physical and tactile**: a
thing has weight, a surface and a sound, a connection can be overloaded, a tool works on what
its tip touches and uses something up, electricity comes down a cable somebody plugged in.
The workshop so far has parts, pins, screws and welds as a hard-coded Rust table with no
material, no sound, no load on a joint, no grouping and no electricity. This record defines
the building blocks that the rest of the game (and multiplayer after it) is made of.

Five use cases drive it and are the acceptance test of the design (§8): a battery with a
socket, an electric motor that needs a source, a welding torch that melts iron rods into
welds, a screwdriver that uses up screws or nuts and bolts, a generic button.

## 1. Principles

1. **Data over code.** A new part, battery, tool, material or effect is a file in a package:
   a prefab under `prefabs/kinds/` or an entry in `tables/materials.json`, `tables/effects.json`,
   `tables/tools.json`. Rust owns mechanisms (a circuit solver, a stress monitor, tool verbs);
   data picks and parameterises them.
2. **Composition by components, addressed by NAME.** A thing is what its components say:
   `body.Body` + `power.Source` is a battery, `body.Body` + `tool.Tool` is a tool. No kind
   enum decides behaviour.
3. **One API for players, scripts and agents, in both directions.** Whatever a hand or a tool
   does goes through a method a script or an agent can call, and every operation the brief
   gives a player (move, turn, shift, copy, delete a machine; make every kind of joint) has a
   hand or editor action, not only a method.
4. **Simulation state is components and resources; presentation is derived.** Particles and
   voices are never state.
5. **Events are born inside a tick.** A method called between ticks (control plane, stasis)
   only writes state; a tick system turns that state into the signal or the burst. Queued
   events are not in snapshots, so this is what keeps "save, step" equal to "restore, step".
   Each such method has a test: call, snapshot, step, hash; restore, step, same hash.
6. **Signals are the nervous system.** Systems tell scripts what happened (`joint_broke`,
   `pressed`, `power_on`) through `core::Signal`. What every body does every tick (impacts)
   travels as a typed tick-local event and becomes a Signal only for those who ask.
7. **One connectivity rule.** "What is joined to this" is answered by one function,
   `build::connected_set(root, rule)` (§3), for layer moves, stasis drags and machines alike.
8. **Input is hostile.** Component fields are validated when deserialized (finite; positive
   where a division follows), a missing material, tool or effect name is ordinary input, every
   system skips dead entity references, and nothing non-finite is ever stored.
9. **The engine gets primitives, the game gets meaning.** gv_physics learns to report joint
   loads and impacts; gv_render to draw sprites; gv_audio to play at a point and keep a loop;
   gv_script to relay a signal; gv_assets to capture a list of entities. Materials, machines,
   stress, effects, tools and power are game plugins in `apps/gravivarg`.

## 2. Body and material (`body` plugin)

A **body** is any simulated entity: `core.Transform2D` + `physics.RigidBody` +
`physics.Collider` + `body.Body`. The bench is a body; a gear is a body that is also a
`build.Part`. A collider without `body.Body` counts as the default material.

`body.Body { material, volume?, friction?, restitution?, look? }`
- `material`: a name in the materials table (unknown: the default material, and
  `body.info` says so). With `volume` (m³) the mass is density × volume and the inertia keeps
  the authored ratio to the mass; the centre of mass is never touched. Without `volume` the
  authored `physics.MassProps` stand.
- The optional fields override the material for this one body. An empty `look` leaves
  `render.Visual.material` alone (cooked parts keep the materials baked into their mesh).
- `body::apply(app, entity)` is the one writer of `physics.Collider.friction`,
  `.restitution`, `physics.MassProps` mass and inertia, and `Visual.material` for an entity
  with a Body. It is a function, called by `build::spawn`, `body.set`,
  `body.define_material` and the editor's settle, so it also works in stasis where no tick
  runs; a Tick-185 system calls it for bodies whose components were written raw.

Resource `body.Materials { default, materials: BTreeMap<name, Material> }`: serialized state,
so a save carries the materials it was made with.
`Material { density (kg/m³), friction, restitution, look, effects: {event: effect name}
(impact, scrape, destroy), tags: set of names (metal, weldable, conductive, …), props:
{name: number} }`. The layout is fixed now; the three open maps are where later features put
what they need, so a new property does not refuse old saves. Built-in table: steel, iron,
aluminium, brass, copper, pom, rubber, wood, glass, read from `tables/materials.json` of the
mounted packages in package order; a loaded save's table wins. `body.define_material` and
`world.set_resource` are the writers; both are checked (density > 0, friction ≥ 0,
0 ≤ restitution ≤ 1, all finite).

**Stage 1 changes no behaviour.** Every catalog kind states `volume` so that its mass is
today's (gears POM 1410, rods steel 7850) and a `friction` override equal to today's number
(wood is 0.8, 0.6 and 0.7 today, depending on the part); every built-in restitution is 0. A
test pins mass, inertia, centre and friction of every kind to numbers captured before the
change. Bounce comes later, as its own commit checked against the stability table.

API (`body.*`): `materials`, `define_material`, `info {entity}`, `set {entity, material?,
overrides}`, `copy {entity, at?, layer?}` (a loose copy of one body), `destroy {entity,
effect?}`. Destroy marks the body; the tick plays its material's `destroy` effect, sends
`destroyed` to it and its machine, and removes it through `build::delete` after the scripts
of that tick ran. `build.delete` stays the silent removal for editing.

`body.copy` is not part of stage 1: it arrives with `machine.copy` in stage 5 (both need
gv_assets to capture live entities).

## 3. Connectors, joints and stress (`joint` plugin, on top of `physics.Joint`)

**One vocabulary.** A connector is the entity a player addresses; its kind is one of
`weld`, `screw`, `bolt` (fixed joints), `hinge` (a part on a pin: today's axle), `slide`
(prismatic; with a position motor it is a sprung slide), `spring` (a new physics kind: a
spring between two points, `{anchor_a, anchor_b, rest_length, stiffness, damping}`), `rope`,
`dock` (§7) and `link` (rope segments, internal). A fastener is the joint entity itself with
`build.Fastener {kind}`; a hinge is a pin (`build.Anchor`) whose lock joint comes and goes; a
rope is a `build.Cable`. `tidy`, `delete`, `connectors()` and the connector limit cover every
kind. `joint.make {kind, a, b, at, strength?, …}` is the one maker; `build.fix`, `build.axle`
and `build.rope` stay as its short forms.

**One connectivity rule**, `build::connected_set(root, rule)`:

| Rule | Follows | Used by |
|---|---|---|
| `fastened` | welds, screws, bolts, links, slides, springs, docks | (inside the others) |
| `carried` | fastened, plus the pins a member hosts and the parts on those pins | the hand's hop |
| `bound` | fastened and hinges, both ways; not ropes, wires or docks | machines (§5) |
| `tied` | bound, plus ropes, docks and gripping hands | stasis drags |

Holding a chassis and hopping takes its wheels along (refused today); holding a wheel and
hopping pulls it off its axle (as today).

**Load.** gv_physics reports, for every joint, the wrench it applied in the last tick: force
(N) and torque (N·m) about the joint's anchor, averaged over the tick's substeps, kept in the
physics state. rapier's stored joint impulses cannot give this (they are orthogonalised and
ordered differently on its two solver paths), so rapier 0.36.1 is vendored with one patch:
both write-back paths add up `impulse × jacobian` of every row into a new serialized field,
and gv shifts the torque to the anchor. The gate is analytic: a beam welded to the bench
reports F = m·g and τ = m·g·L/2, also with 64 welds awake, natively and in wasm. A joint
with a sleeping body keeps its last value.

`joint.Stress { break_force?, break_torque?, yield_torque?, bend_rate, max_bend, hold, effect?;
  state: load {force, torque}, peak, over, bent }` sits on the **connector** entity (the
fastener, the pin), so it survives a lock that is remade.
- System `joint.stress` (Tick 530): copies the load; when it stays over a limit for `hold`
  ticks (default 2; a sleeping joint does not count) the connector **breaks**: a fastener is
  removed, a hinge frees its part and keeps the pin, `joint_broke {joint, kind, pos, a, b,
  force, torque}` goes to both bodies and the effect plays there. The parts come apart in
  the next tick, and collide with each other again.
- A hinge counts `break_force` only: a parked motor holds whatever torque it is given (#56),
  and a test keeps it so. Ropes do not break in the first version (their tension is readable).
- A weld with `yield_torque` **bends** (after breaking works): while the tick's torque is
  over it, the rest angle moves the way the load pushes, in capped steps; `joint_bent` is
  sent when it starts, and past `max_bend` it breaks. A weld sags before it snaps.
- A connector made without a `strength` has no Stress and never breaks, so today's scenes
  behave as before. Tools give the strength of what they used up (§6).
- `joint.break {joint}` sets `over = hold`; the next tick breaks it (principle 5).

API (`joint.*`): `make`, `info {joint}` (the connector or the raw joint: kind, bodies, load,
peak, limits, bent), `set {joint, strength | limits}`, `break {joint}`.

**As built in stage 4** (docs/systems/joint.md is the reference; where it is more specific
than the text above, it is what the code does). Part A, the vocabulary and the rule; part B
(after it) made connectors carry a load and break; part C made welds bend before they break.

- **The vocabulary is `build.Fastener.kind`**, extended from `screw, weld, link` to `screw,
  weld, link, bolt, slide, spring, dock`, saved by position (new kinds at the end, pinned by a
  test). `tidy`, `delete`, `connectors()` and the limit of 1 024, `build.state`, the editor's
  selection and inspector and the typed results cover every kind. `dock` is reserved: the
  rules follow it, `joint.make` refuses it ("sockets make docks").
- **`joint.make {kind, a, b?, at, ...}`** makes every kind but `dock` and `link`. The plugin
  `joint` (apps/gravivarg/src/joint.rs) had no components and no systems in part A: it was
  the API group over what `build` holds (part B added `joint.Stress` and the system
  `joint.stress`, part C `joint.Bending`). `build.fix`, `build.axle` and `build.rope` are its short
  forms through the same makers (`connect::fasten`, `axle_as`, `rope_as`). A parameter of
  another kind is refused, never ignored. (`strength` and `stress` came with part B.)
- **A slide or a spring without a second body is held to a point of the board**: a fixed body
  without a shape, `build.BoardPoint`, made and removed with its connector. That is one more
  component than the text above names.
- **A sprung slide's motor is a force** (`MotorModel::Force`), so its stiffness is in N/m
  whatever the masses; a block rests `m·g / stiffness` from the spring's rest (tested).
- **`joint.info`** reads kind, bodies, point, layers and the load (force, magnitude, torque,
  solved); a rope's load is its tension; a pin's lock joint answers as its hinge, a hand's
  grip as `grip`, anything else as `raw`. (Limits, peak and count came with part B.)
  `joint.list {entity?}` and `joint.connected {entity, rule}` are two reads the text above
  did not name.
- **`build::connected_set(world, root, rule)`** replaced `build::group_of` and
  `editor::rigid_set`; both are kept as oracles in the tests and agree with `fastened` and
  `tied` on the workshop scene, the rover, the crane, the gear train, the two-player session
  and a machine with every kind. `carried` is one way through pins (host → pin → part) and
  is what every layer change moves, not only the hand's hop: `build.snap`, `hand.hop`,
  `hand.snap`, `editor.layer`. The cap of 2 048 stays, counted for bodies and for connectors
  each, and a cut set is refused whole by whatever would move it.
- **The one behaviour that changed**: a host changes layer with the parts on its pins (it was
  refused: the part on the pin was in its way). A part still comes off its pin when it is the
  one that changes layer. A body held to the board by a slide or a spring does not change
  layer.
- **The golden hashes of worlds that hold a fastener changed once**, by the layout
  fingerprint of `build.Fastener` (three kinds to seven) and by nothing else: the tests put
  the old fingerprint back into the saved bytes and get the hashes of before the stage.
- **Looks**: a bolt is a six-sided head, a slide a steel rail over its travel, a spring a
  brass band of rings stretched between its ends (not a coil; a plain line was tried and
  could not be told from a rope). `build.follow` places them; they are not state beyond their
  entity's transform and visual.
- **The editor has no mode for bolts, slides and springs** until stage 7 (it has since: §6,
  "As built in stage 7, part B"); `joint.make` is the way. It selects, describes, moves and
  deletes them.

Part B, stress and breaking:

- **`joint.Stress` is as the text above says, with two fields more**, both state of the rule
  against false breaks: `quiet` (solved ticks left in which the load is read and not
  counted: 4 for a Stress that is new and for a hinge whose part was just put on; an author
  may state 0 to 600) and `joint` (a hinge's: the lock joint the count is of, so that a lock
  that was remade starts anew). `load` and `peak` are sizes. The bending fields
  (`yield_torque`, `bend_rate`, `max_bend`, `bent`) were in the layout and checked from part
  B on, and read from part C on. Every field is checked whenever a Stress is read.
- **`hold` counts a tick at k times the limit as k ticks**, so with the default `hold` of 2 a
  load of twice the limit breaks in its tick. Without that no blow would ever break
  anything: a blow lasts one tick (a 40 g weight dropped 5 cm on a welded beam reads 38
  times the beam's weight for one tick, then 1). What `hold: 2` means as built: blows of up
  to twice the limit pass, stronger ones break at once, a static overload breaks in two
  ticks.
- **The rule against false breaks was chosen from a measured table** (joint.md, "No false
  breaks": 16 ways a connector comes to carry a load, with the workshop's settings and with
  the defaults). With the workshop's settings nothing in it reads more than 0.1 % over its
  static load; with the defaults a structure made in one go reads up to 1.35 times its load
  in its first three ticks. Hence four quiet ticks for a new Stress, counted in solved
  ticks. A restore, a wake, a scene load, a layer change, a move in stasis and a scale
  change need nothing. **It does not cover a long chain made in one go** (more than sixteen
  connectors in series with the workshop's settings, more than four with the defaults): the
  chain gives, and its links carry up to twice their static load while it settles. That is
  left open, with numbers and a test, in joint.md.
- **`joint.stress` (Tick 530)** reads `PhysicsState::joint_load` and the component and
  writes the component: nothing for a joint that sleeps, nothing at all in a world without
  a Stress. A break removes a fastener, or frees a hinge's part and keeps the pin with its
  limits; `joint_broke {joint, kind, pos, a, b, force, torque}` goes to both bodies in the
  same tick; the most overloaded of a tick breaks first. The parts get no impulse: measured,
  a freed part moves at 1.0000 of free fall.
- **A hinge and a spring are judged by force only** (a parked motor holds a moment a million
  times a torque limit written raw into its Stress; a spring carries no torque). A rope takes
  no limits: refused with a hint.
- **`strength` is `break_force`, and `break_torque` = strength × an arm of the kind**: weld
  5.5 mm, screw 2.8 mm, bolt 3.4 mm, slide 6 mm (the sizes of the marks as they are drawn).
  The text above did not say how a force becomes a torque limit.
- **API**: `joint.make {strength | stress}`, `joint.set {joint, strength | stress,
  reset_peak}` (`stress: null` takes the limits away, `{}` is a gauge), `joint.break {joint}`
  (the count is written, the next tick breaks it: principle 5), `stress` in `joint.info` and
  `joint.list` when the connector has one (the key is left out otherwise, so replies of
  worlds without a Stress are what they were). A tool item whose kind file states a
  `joint.Stress` hands it to the connector it makes; no shipped kind states one until the
  tools of stage 7 (§6).
- **Effects**: `break_weld`, `break_screw`, `break_bolt`, `break_hinge`, `break_spring` and
  `break` in the effects table (the `snap` synth), at strength 0.7 at the limit to 1 at
  twice it; looked at in headless renders, and each measured against the impacts: louder
  than the hardest hit by peak and by A-weighted level, nothing clipped (effect.md).
- **No golden changed.** A world without a Stress has no column of it and hashes as before;
  one new golden pins a workshop of breaks for both rigs, natively and in wasm.

Part C, bending (joint.md, "Bending"):

- **The rule is the text's, with its numbers**: in a tick that is counted and in which the
  connector does not break, a weld, a screw or a bolt whose torque is over its
  `yield_torque` moves its rest angle by `bend_rate` × dt × min(1, (|torque| − yield) /
  yield) rad, the way the load pushes its second body; `bent` is the signed sum; at
  `max_bend` it breaks in that tick. Any other kind refuses a `yield_torque`. The gate is
  analytic: a beam (m, L) welded by its end rests where m·g·(L/2)·cos(angle) is the yield
  torque (measured within 0.0002° of acos; the gate asked for 3°), never moves with a yield
  torque over m·g·L/2, and snaps at `max_bend` in the tick the rule gives; the same after a
  restore at every tick of a sag and of its snap; with the workshop's settings and with the
  defaults, natively and in wasm.
- **The fixed joint is edited in place, and since stage 4's review what hangs on it turns
  with it** (`joint/bend.rs`). The step is written to the rest angle of the connector's
  `physics.Joint`, and the side that hangs on the connector alone (bodies joined by fixed
  joints, hinges and slides) is turned about its point by the same angle in the same tick;
  the solver measures the load in the next tick and the bodies are woken, so a bending
  joint is never at rest. A connector whose two sides are both held (a closed loop) does
  not bend; a step goes downhill only (the way the side's weight goes down, to the bottom
  at most); a turning part is kept out of the part it is welded to (it turns on the edge it
  presses on, and a turn that would take it more than 1 cm off the connector's point tears
  the connector: it breaks, `why: "bent"`) and out of everything else (the step is halved,
  then not made). The review found the solver's way (the rest angle alone, the body brought
  there by position correction) sank a bent block 6 mm into its post, read 105 times the
  load in a closed loop and fought between two yielding welds side by side. Bending adds no
  energy (measured: height and motion of a sag never rise; with a weight on the beam, up to
  `bend_rate` 5, counting what the solver's give holds, by at most 1.3e-6 of it in a tick).
- **Fixed fasteners that join the same two bodies share their load** (stage 4's review):
  the solver hands the whole of it to one of them, so each is judged by its share, the
  least-loading split for their capacities; such a group does not bend.
- **One component more than the text names: `joint.Bending {still}`**, on a connector that
  is bending: the solved ticks since its last step. `joint.Stress` kept its layout.
- **`joint_bent` is said once for a bend, and a bend ends after half a second without a
  step**, not after one tick without one. The text says "sent when it starts"; by "the tick
  before made no step" a loaded beam that sags to rest would have said it 24 times (its
  torque wobbles around the yield torque as it slows down). Thirty solved ticks without a
  step end a bend.
- **`joint_broke` carries `why`** (`"force"`, `"torque"`, `"bent"`, or `"asked"` for
  `joint.break`) **and `bent`**. The text had neither.
- **There is no `hold` for bending**: one tick over the yield torque is one step, so a blow
  dents a weld by up to `bend_rate` / 60 rad a tick.
- **`strength` on a weld gives a yield torque**: half its break torque, 1 rad/s, a
  `max_bend` of 0.5 rad, the three numbers kept after looking at a rod with a weight on its
  end in the workshop (a weld at 75 % of its break torque sags 29° in 1.15 s and snaps; at
  54 % it sags 22° and holds). A screw and a bolt get none from `strength`: they hold or
  let go. `stress {..}` states everything itself.
- **`joint.set {joint, bent}`** puts a bend where it says (0 straightens it) and turns what
  hangs on it there; it is the only way back, and it is refused where a tick's step would
  not be made (both sides held, a body pushed into another, the connector torn open).
  `bend_rate` ends at 5 rad/s, a twelfth of a radian a tick: it ended at 30 until stage 4's
  review measured a rod with a weight overshooting its rest by 12° there and the energy
  rising by 3.6e-4 of it in a tick (3.1e-6 at 7 rad/s, 1.2e-6 at 5).
- **Effects**: `bend_weld` and `bend`, from the `thud` synth (no synth kind was added: the
  numbers of `ratchet`, the other candidate, did not fit), when a bend starts and again for
  every 0.05 rad, decided from state alone; 14 dB(A) under the weakest break (effect.md).
- **Goldens.** Part B's hashes hold for its workshop when the two welds state their limits
  (a weld without a yield torque is part B's weld) and its signals without the new keys.
  As the scene was written, with `strength`, its two state hashes and two signal digests
  changed on purpose (what `strength` writes into a weld's Stress; `why` and `bent` in the
  signals), and both sets are asserted. One new golden pins a workshop of sags for both
  rigs, and one new golden picture a weld bent under its load at rest, at the workshop's
  camera (`weld_bent_workshop.png`, headless Metal). Every other golden hash and picture is
  unchanged. Stage 4's review changed on purpose the sags' golden (both rigs) and the
  defaults' state hash of the breaks (the side turns with the step; the signals of the breaks
  are the same).
- **Looked at**: a rod welded to a block with a weight screwed to its end, the weld's load
  at 76 % of its break torque: the rod turns stiffly about the bead, which stays on the seam,
  flakes fall at each creak, 26° after a second, the snap in 1.13 s with the weld's sparks.
  It reads as a joint giving way; the rod does not bow (joint.md, "Known limits").
- **`joint.set` refuses limits under which what a connector has bent already breaks it**
  (a `max_bend` at or under its `bent`, a weld's `strength` on a weld bent past 0.5 rad),
  unless the same call takes the bend out.

**As built in stage 7, part C: a weld bends under work, not only downhill** (joint.md, "How
it moves"; `joint/bend.rs`, `Bender::aim` and `Lift`). From stage 4's review until this part
a step went downhill only, so a hand or a spring pushing a beam up held its weld rigid. Now
a step is the part the side's weight takes (downhill, to the bottom at most, as before) and,
beyond it, as much of the rest as lowers the energy of what pushes the side by at least the
work of bending (yield torque × the rest's angle): the side's height in the gravity, plus
½·k·(L − L₀)² of every spring with one end on it, less the push of every solid hand that
presses on it (within 2 mm, its drive's force toward its cursor, constant over the step)
times the way its point of contact goes. Why it is right: a slow plastic bend goes as far as
the work of its loads pays for the work of bending, in the loads' direction. Why it cannot
pump: every step lowers that energy and keeps the bodies' motion, so the world gains no more
than a hand's drive gives; the solver's give, a swing, a blow and a motor's torque through
the weld pay for nothing, so a side pushed by its weight alone is never lifted. Nothing was
added to the state (no component, field, method or event): the rule reads the springs, the
hands and `input.Players` as they are, and a hand's contacts from the shapes
(`layers::touching` in gv_physics). Measured, both rigs, natively and in wasm
(`tests/joint_work.rs`): a hand bends a rod that yields at three times its moment up 0.80 and
0.77 rad, its drive paying 0.93 and 0.62 J for 8.5e-4 and 8.2e-3 J of height; a spring bends a
bracket up 0.0997 and 0.0995 rad with the energy falling (stage 4's rule: no bend in either);
a motor lifting an arm through a weld bends it downhill as before; the stage-4 pump case gains
nothing in 600 ticks, nor a welded L thrown spinning, and these, a hand and a spring without
gravity end with the state hashes stage 4's rule gave. No golden changed: every state hash,
signal digest and picture the joint, machine and tool tests pin is as it was
(`weld_bent_workshop.png` too), natively and in wasm. Left: a motor, a blow or a part
pressing on a side pays for nothing, a bend still turns one side about the connector's point,
and a side pushed by a spring or a hand is not bent in series (joint.md, "Known limits").

## 4. Effect (`effect` plugin; sprites in gv_render/gv_gfx, loops in gv_audio)

An **effect** is a named recipe: a sound and any number of particle bursts.
`EffectDef { sound?: {ref, volume, pitch, jitter}, particles: [ {count, life, speed, spread,
gravity, drag, size: [from, to], color: [from, to], blend: add|alpha, shape: spark|puff|dot,
stretch} ] }`; an effect's strength scales its volume and its particle count. Recipes are a
**runtime table** read from `tables/effects.json` through the package override stack: they
are presentation, not in the state hash, and an unknown name plays nothing.

- **One-shots.** Simulation code calls `effect::emit(app, name, pos, layer, strength, dir)`
  inside a tick, which queues a tick-local `effect.Burst` event. `effect.emit` from outside a
  tick goes straight to the presentation pool and returns a constant.
- **Continuous.** `effect.Stream { effect, on, rate, pitch, offset, drive?: {component,
  pointer, scale} }` is a component (state): a torch's arc, a motor's hum whose pitch
  follows its speed through `drive`.
- **Presentation** (runtime, never hashed). A PostTick system turns the tick's bursts and
  streams (rate × dt, seeded from tick and entity) into particle bursts; a particle is drawn
  in closed form from its burst and its age, so the Frame stage only draws (camera-facing
  unlit sprites, a new instanced pipeline, additive for sparks, alpha for smoke) and
  reconciles voices. Sounds are started for the last tick or two only, merged and capped;
  loops are keyed by (entity, effect, sound) and fade while paused. A restore clears the
  pool and stops the loops. With `--audio=off` or no GPU, bursts are counted and dropped.
- **Wiring.** gv_physics publishes `physics.Impact` (a typed tick-local event, one per pair
  whose contact force first rises over the lower of the two colliders' thresholds: colliders,
  point, normal, force, impulse; sorted by entity pair). `effect.collect` turns each into the
  two materials' `impact` effects. The `impact` *Signal* goes only to colliders that ask.
  Joint breaks, tool work, destruction and switches call `emit`.
- `audio.Emitter` stays the engine's signal-to-sound primitive; the workshop's collision
  sounds come from materials only.

**As built in stage 2** (docs/systems/effect.md is the reference; where it is more specific
than the text above, it stands):

- `EffectDef` also has `doc`; `sound.ref` is one sound or up to 8 variants, with `volume`
  0..4, `pitch` 0.05..8, `jitter` 0..0.5 and a `bus`. The table file also holds one `impact`
  settings object (`min_speed`, `full_energy`, `pitch_mass`, `pitch_power`,
  `refractory_ticks`, `settle_ticks`). The file rules are those of `tables/materials.json`; the table is
  critical content behind the loading gate `effect`.
- `effect::emit(app, Emit { effect, pos, layer, strength, dir, pitch, source })`. A tick keeps
  its 64 strongest bursts; a frame hears the ticks it may have run (`max_ticks_per_update`,
  8 by default), starts each sound once (the bursts of one effect, and bursts that drew the
  same sound, are one: the loudest) and 12 sounds at most, within a level budget of 0.9.
  Variant and jitter come from (tick, place in the tick), never `core.Rng`.
- The impact system is `effect.impacts` (PostTick 880, before `body.announce`), not
  `effect.collect` (which moves the tick's bursts to the pool, last in PostTick). It judges a
  hit by its impulse: v = I / m (reduced mass), E = I² / 2m, strength = sqrt(E / full_energy),
  pitch = (pitch_mass / mass)^pitch_power from `libm`, within 0.88..1.14 (the mass moves the
  pitch by less than the materials are apart). I is the whole hit: what `physics.Impact`
  reports plus what the next tick will take and what the step before took, for which
  `effect.motion` (Tick 496) remembers how the awake bodies moved when the tick began. The
  hits of the 30 ticks after a scene was loaded are its parts settling: counted, not played.
  `effect.destroyed` (895) plays what the `destroyed` signal names.
- **The threshold lives in the body plugin, not in the effects table**: `body::apply` writes
  `physics.Collider.impact_threshold` = 3.5 × 9.81 m/s² × mass (at least 0.05 N) for every
  dynamic body with a known mass, unless `body.Body.impact_threshold` states one. It is state
  (it decides what physics reports), so its constants are code, not runtime data.
- **`--audio=off` is not "no audio"**: the engine keeps its offline mixer there, effects are
  started in it and `audio.render_offline` measures them. Bursts are counted and dropped only
  without the audio runtime or with a suspended output.
- A hand emits no impact effect of its own; a body without a known mass is infinitely heavy.
- `effect.define` (control only) adds a recipe over the files' table: it stays while the
  packages are mounted again (a bundle being written) and goes when a table file is read
  again.
- Deviations from the stage's budget, with numbers in effect.md ("Cost", "Known limits"):
  the thresholds add about 5 % to `physics.step` (3.0 to 6.8 % measured; 3 % was the limit;
  the fix is in rapier; a test holds it under 8 %); the effect systems take 1.2 % of the tick on the rover scene
  (1 % was the limit and 1.5 % is what the test now holds: the memory of the whole-hit rule
  is a walk over the awake bodies in every tick, and the way back under 1 % is for gv_physics
  to report the speed a pair closed at);
  and a hit closing at under 0.143 m/s can go unreported by physics (1 of 100 at 0.13 m/s).

**As built in stage 3** (sight, streams, loops; docs/systems/effect.md is the reference, and
where it is more specific than the text above, it stands):

- **Particles are records, not particles.** A tick keeps one record for a burst whose recipe
  has particles (recipe, place, layer, direction, strength, tick, a seed from the tick and
  the burst's place in it); the Frame system `effect.particles` (-10, before
  `render.extract`) draws every particle from its record and its age in closed form (the
  solution of dv/dt = g - k v in f64 with `libm`) and feeds gv_render's sprites. The clock
  is the picture's (the tick and the alpha the parts are drawn at; 1 while paused), so
  paused is frozen and the same tick gives the same picture in two engines. Without a
  renderer nothing is computed per particle and the counts are the same in every mode.
- A recipe got `from` (the strength a burst needs for it) and `surface: none | slide` (the
  particles of a hit start on the open side of the plane through the burst's place across
  its direction and slide along it when gravity brings them back; all in closed form).
  `stretch` is a time in hundredths of a second for every shape (a dot becomes a chip that
  flies end on), and a particle's alpha falls to nothing over the last fifth of its life
  whatever its colours say.
- **Both bursts of a hit have one direction**: along the normal, out of the heavier body
  (stage 2 gave each its own way; nothing read it then), so the glints of a marble and the
  dust of the bench both fly up.
- **Bounds chosen**: 512 live records of the bursts of streams and 512 of all other bursts,
  the oldest giving way in each half (not "about 512, the weakest first": with one pool
  ranked by strength twenty arcs took every record and a hit made no spark; a test showed
  it); 4 096 particles drawn in a frame, every record thinned by the same factor when more
  are alive (not the oldest dropped: a flood then loses whole bursts; the factor became a
  cap in the review, below).
- **`effect.Stream`** is `{effect, on, strength, pitch, rate, offset, dir, drive?}` with
  `drive: {component, pointer, scale, pitch: [at 0, at 1], volume: [at 0, at 1]}`. The
  PostTick system `effect.streams` (920: after the scripts and `body.remove`) emits
  floor((t + 1) r dt + phase) - floor(t r dt + phase) bursts in tick t, the phase from the
  entity; it has no accumulator and never writes the component. An emission makes
  particles only and is counted, not listed; in the tick's cap of 64 the emissions give
  way before anything else, so a hit is never dropped for a stream.
- **Loops are keyed by the entity** (not by entity, effect and sound: gv_audio cross-fades a
  key whose sound changes) and held by the Frame system `effect.loops` (-940) from state in
  every frame; nothing is reconciled or stopped by this plugin. They are not held while the
  simulation is paused. `EffectDef.loop` is `{ref, volume, pitch, bus, fade_in, fade_out}`.
- **A level budget for loops** was added (0.75 for the sum of volume × gain of the 16
  loudest; over it all are held quieter by one factor): loops of one sound that start in
  one frame are in phase, and twenty arcs flattened the limiter without it.
- **"Seen to turn on"** is a memory of the pool (the streams that were on in the last
  tick), primed with the streams that are on when a world is restored or replaces another:
  those play no start sound. The start is a burst of its own (source `stream_start`).
- **The drive is read in frames only**, for the 32 loudest loops in earshot (before their
  drives), at 0.64 µs each in the test profile; a drive that reads no number is level 0,
  counted, with one warning per (component, pointer).
- **No method switches a stream** (`entity.set` / `entity.patch` do); `effect.streams`
  (host) lists them with what their loops do and would do.
- **No golden hash changed**: the new component type is in no registry recording and on no
  shipped part or scene. New goldens: tests/golden/effects_seen.png and the pinned counts
  and render hash of tests/effect_seen.rs and tests/effect_loops.rs.

**Changed by the review of stage 3** (effect.md and render.md have the measurements):

- **A glow is held, not emitted.** A particle recipe that is `held` is no particle of a
  stream's emissions: the stream that is on holds one sprite of it in every frame, read
  from the component, at the pose the frame draws its entity
  (`gv_render::extract::drawn_pose`). As particles renewed 60 times a second the arc's halo
  changed by a factor of two between frames, was a strobe at lower rates and trailed a
  moving part by up to a tick's way.
- **A sprite is tested at the depth of its layer's plane**, not of its own quad (gv_gfx):
  the workshop's camera looks 5 degrees down, and a part's face cut the glow in front of
  it in half.
- **What a hit throws comes out from under the part**: a recipe can be `behind` (half a
  layer behind its plane), and the half of a hit that belongs to something without a depth
  layer (the bench) is on the layer of the part that hit it, not on layer 0.
- **Sparks need something hard**: a `hard` recipe counts strength × (1 - `soft` of the
  impact effect of what was hit); wood and plastic are 0.5, rubber 0.8.
- **Thinning is a cap, not a factor**: every recipe of every record draws at most `cap` of
  its particles, the budget's rest going one each to recipes spread over those with more.
  As a share rounded down for every row, 8 192 particles alive in rows of one drew none,
  and eight arcs lost their glow under a hundred shattered marbles with a fifth of the
  budget unused. What the streams hold comes out of the 4 096 first.
- **The loops are a background**: arc 0.16 and hum 0.096 (from 0.5 and 0.3, the same
  balance), so every full-strength hit is 8 dB or more over a running loop; a test keeps
  the ratio.
- **A drive reads its number alone** (`World::get_json_at`: 0.27 µs, whatever else the
  component holds; the whole component written out cost 0.64 µs and grew with its size).
- **`render.draw` inside a tick does not see the frames** (gv_render): no totals in the
  reply, never refused for what is live, "one frame" is until the next tick. A hook that
  drew in every tick was switched off after 163 ticks without a frame.
- Goldens changed on purpose: tests/golden/effects_seen.png (the arc burns on a block; the
  retuned hits) and the new effects_seen_workshop.png; the digests of bursts in
  tests/effect.rs (the bench's bursts carry the layer of the part that hit); the render
  hash of tests/effect_loops.rs (the loops' volumes); the pinned counts of
  tests/effect_seen.rs. No state hash changed.

## 5. Machine (`machine` plugin)

A **machine** is the set of bodies bound together by joints: the unit a player moves, turns,
shifts, copies, deletes and scripts. Welding three rods makes one; nobody has to group them.
Every `machine.*` method takes any entity and acts on its `bound` set (§3).

A machine gets a **root** when it needs to hold something: a script, a pivot, a name, a kind.
`machine.Machine { kind?, name?, pivot: {body, local}, listen: [signal names] }` on the root
entity, whose `core.Transform2D` follows the pivot (Tick 540). `machine.Member { machine }`
on its bodies and on its script entities. Pins, joints and sockets belong to the machine of
their body (derived).

**Membership follows connectivity** (`machine::track`, called by `build::tidy` and at Tick
532; a derived member index is rebuilt after a restore):
- a loose body bound to a member joins that member's machine (the nearest member decides;
  ties go to the lower root);
- a member no longer bound to the pivot body leaves: when a weld breaks, the half without
  the pivot is loose again;
- two rooted machines joined together both keep their members and scripts (a battery welded
  into a car is still a battery); whole-machine operations act on the bound set, so they
  take both;
- the pivot body gone: the pivot moves to the lowest remaining body, keeping its world
  point; no bodies left: the root and its scripts go.
The root hears `member_added {member}` and `member_removed {member, why}`.

**Scripts.** A behaviour is a script entity of the root (`machine.script {entity, src,
vars}`): any number per machine, each with its own `vars`, `enabled` and error. gv_script
gets a relay hook that `dispatch()` asks for extra receivers; the machine plugin answers with
the script entities of the target's machine, so they hear what happens to any member, with
`member` added to the data, in every cascade round. `listen` names the signals that cost
something to make (`impact`, contacts): naming one turns it on for the members. A script
finds its machine with `gv.get(self.entity, "machine.Member").machine` and its parts by role
with `machine.members {entity, name?, with?}` (names scoped to the machine), never by ids
kept in `vars`: a copy does not remap those. A copy starts its scripts afresh with the same
`vars`.

**Kinds are prefabs.** Every prefab under `prefabs/kinds/` of a mounted package is a catalog
kind, one body or a whole machine (`build.catalog`, the parts panel, `build.spawn {kind}`).
The catalog becomes a registry filled at mount (the set of kinds is fixed until the next
mount); a kind's room is its colliders' boxes per relative layer, checked before anything is
spawned; its bodies and connectors count against the limits; every body is a `build.Part`.

**As a whole** (`machine.*`): `info`, `list`, `members`, `bounds` (union of the bodies'
tight boxes), `move {to | by, rot | turn}` (rigid, about the pivot, world pins that hold a
member included; in a running simulation velocities turn with it; refused while a hand
holds a member), `pivot {body, local | at}`, `shift {delta}` (all layers at once or
nothing), `copy {at | by, layer?}` (gv_assets captures the entity list as a prefab value and
spawns it; references to anything outside are dropped; world pins and layers are fixed up),
`delete`, `save {name}` (writes a prefab kind: host only), `script`, `name`. A script
controls its machine's children with `body.destroy`, `body.copy` and `build.spawn`.

**By hand.** In the editor a second click on a selected part selects its machine; drag,
turn (about the pivot), layer, duplicate and delete then act on the machine. In play the
hop takes what the held part carries.

**As built in stage 5, part A** (the groundwork in the engine crates and the body plugin;
docs/systems/assets.md, scripting.md, joint.md and body.md are the reference). No component
and no system was added, so no golden hash changed; the game build has one method more
(`body.copy`: 200).

- **gv_assets: `capture_entities(app, &[Entity], &CaptureOptions {origin, exclude})`** →
  `(ResolvedPrefab, CaptureReport)`. Every component by NAME as `capture_scene` writes it;
  `core.Transform2D` relative to `origin` (f64, libm), nothing else moved (a world-frame
  vector or a `physics.DepthLayer` stays as it is: the caller edits the value). A reference
  between listed entities becomes prefab-local (`"@#i"`, bound on spawn); one to anything
  else is taken out and reported (`DroppedRef {index, entity, component, pointer, id,
  alive, dropped: field | element | component}`), never kept as a raw id. Capture, spawn
  elsewhere, capture again gives the same value. Refusals: an empty list, a dead entity, one
  listed twice, an unknown `exclude`, a component with no JSON form. 10 000 entities: 72 ms
  to capture and 48 ms to spawn (native debug test build; 101 and 62 ms in wasm).
  **For `machine.copy`**: the capture takes every id-shaped string for a reference,
  including those in a script's `vars` (agent-friction #132); `body.copy` copies
  `script.Script` apart to keep `vars` as they are, and the machine plugin has to choose
  the same or say otherwise.
- **gv_script: the relay** is a runtime hook, `set_relay(app, |app, signal| receivers)` /
  `clear_relay`. `dispatch()` runs the target's script, then each receiver (sorted, once,
  not the target, not dead, only those with a script) with the data and `member: <target>`
  (an object gains the field; null becomes `{member}`; anything else `{member, value}`), in
  the same cascade round, then the mods. Budget and errors are those of the target's
  delivery. No hook: nothing changes.
- **gv_physics: no preload.** The gate was measured first, and it holds without one: at
  rest the load is in the poses (each weld stretched by what hangs on it), and a capture
  carries the poses. Copies of welded chains of 16, 32 and 64 blocks, settled and spawned
  beside themselves with limits a tenth over each link's static load, read within 0.065 %
  of static from their first solved tick in both rigs and break nothing in 600 ticks; the
  same chains with the poses they were made with break every link (ticks 3 to 138).
  Warm-starting the joints' impulses changes the first reading by 1e-5 and the poses by
  2.4e-7 m, so nothing was built: `joint.make` is unchanged (joint.md, "A copy carries its
  load"; tests/joint_copy.rs).
- **`body.copy {entity, at | by, turn?, layer?}`**: a loose copy of one part of the catalog
  (the room check and the part limit go by its kind; other bodies, hands and ropes are
  refused), made at once because the call only writes state; at rest, joined to nothing,
  not marked; its script starts afresh with the same `vars` (body.md, "Copying").

**As built in stage 5, part B** (the `machine` plugin; docs/systems/machine.md is the
reference). Two components, two systems, eight methods (the game build: 208), two example
scripts.

- **A machine is the `bound` set, not through the ground.** `bound` no longer goes through a
  body that cannot move: two machines welded to the bench stay two, and the bench is no
  member. The other three rules are unchanged; no system asked `bound`, so no motion changed;
  the golden digest of `connected_set` changed on purpose (`CONNECTED_DIGEST`, joint.md).
- **`machine.Machine {kind?, name?, pivot {body, local}, listen}`** on a root entity of its
  own whose `core.Transform2D` follows the pivot (`machine.follow`, Tick 540, writing only what
  differs); **`machine.Member {machine, turned_on}`** on its bodies and script entities.
  Invalid values (a pivot not finite or past 20 m, long or control-character text, an unknown
  or repeated signal) are refused where they are written; data that is not what it says is
  repaired by the next pass with one warning per kind.
- **`machine::track`** at Tick 532 and from `build::tidy` inside a tick (so what
  `joint.stress` breaks is tracked in the tick it breaks, what is made between ticks at the
  next tick's 180), as §5 says: the nearest member decides (a search from all members at once,
  a level at a time, ties to the lower root), the half without the pivot leaves, two rooted
  machines bound together keep both, the pivot moves to the lowest body left keeping its
  world point, a root without bodies goes with its scripts. `member_removed` says why:
  `unbound`, `fixed` (a member that cannot move any more), `full` (past 2 048 bodies). A
  destroyed member is not "removed": the scripts hear `destroyed`. A pass runs only when
  `machine.Machine`, `machine.Member`, the connectors, `physics.RigidBody` or
  `physics.Collider` were written or a fastener's bodies changed: not at rest, not while
  things move, bend, are gripped or driven. It is the whole world's (an adjacency list of the
  bound rule built once, one search), about 3 µs a member in the test profile.
- **`listen`** turns the members' `impact_signal` / contact `signals` on, records what it
  turned on in `turned_on`, and turns that off when the body leaves or the machine stops
  naming it.
- **Scripts**: `machine.script` spawns a script entity of the root (`core.Name` its role).
  The relay answers the script entities of the target's machine (a member, a connector of it,
  the root); gv_script's relay now keeps a `member` the data names itself, so
  `member_added {member}` reaches the scripts naming the body. `machine_impacts.lua` and
  `machine_toggle.lua` show the patterns (parts by role through `machine.members`).
- **API**: `machine.info`, `list`, `members`, `bounds` (reads: any bound set, rooted or not),
  `machine.root`, `pivot`, `name`, `script` (writes; the last three root a machine that has
  none). A body bound since the last tick to a rooted machine is refused as "joins it at the
  next tick".

**As built in stage 5, part C** (a machine as a whole; docs/systems/machine.md, "A machine as a
whole", is the reference). No component and no system: five methods (the game build: 213),
machine kinds in the catalog, the editor's machine selection, the hop's rule and a third
example script. No golden changed.

- **`machine.move {to | by, rot | turn, slide?}`** is rigid about the pivot; the pins its
  bodies host follow them, and the pins of the board and points of the board that hold its
  parts come along (their board positions are written, so they hold it where it went). Room
  is checked for every body with the real shapes first and a refusal names what is in the
  way; `slide` goes along the way as an editor drag does. In a running simulation the
  velocities turn with it. Refused while a hand holds a member (hint: let go) and while a
  fastener holds it to a body that cannot move (the bench, a post: `held_by`).
- **`machine.shift {delta}`** is `build::shift_by` on the bound set with the pins of the
  board: all layers or nothing.
- **`machine.copy {at | by, turn?, layer?}`** and `body.copy` share one capture
  (`body::capture_for_copy`): the bound set, its connectors, the joints that hold parts on
  pins, the roots and their script entities, references made local, the joints preloaded as
  part A measured. **Scripts' `vars` are copied as they are**, not remapped (the choice part
  A left open, agent-friction #132): a copy's script starts afresh with the same `vars`, so a
  script keeps names, not ids. **What holds it to the ground is made again on the board**: a
  pin of the board becomes a new pin of the board at the copied place, and a fastener to a
  body that cannot move (the bench, a post) holds the copy to a new point of the board
  (`build.BoardPoint`, `board` in the answer): the ground body is not copied. Refused whole
  without room (the original counts), past layer 7 or the limits. **The gate holds**: a chain
  of 64 blocks welded to a post, settled, its limits a tenth over each link's static load,
  copied whole reads within 0.037 % of static from its first tick and breaks nothing in 600
  ticks, in both rigs.
- **`machine.delete`** marks every body (`body.Destroy`): the next tick gives each the
  `destroyed` signal `body.destroy` gives it and removes it with its connectors; pins of the
  board, roots and scripts go at the end of that tick.
- **`machine.save {name, package?, doc?, dry_run?}`** (host, no rollback) writes
  `prefabs/kinds/<name>.prefab.json`: the pivot body first, the root of kind `name`, its
  scripts. A machine held to the ground is refused (a kind holds to nothing). **Machine
  kinds**: a kind file of several bodies is checked at mount (every body dynamic and bound to
  the others, references inside the file, nothing on the board, room per relative layer);
  `build.catalog` lists it with `machine {bodies, connectors, scripts, root, layers, rooms}`;
  `build.spawn` makes it whole or refuses before spawning; every body is a `build.Part`; the
  parts panel lists machines apart.
- **The editor**: a second click on a selected part (the inspector's "Whole machine",
  `editor.select {machine: true}`) selects its machine; drag, turn, layer, duplicate and delete
  act on it through the same functions; Escape goes back to the part. **The hop** takes what
  the held part carries, and the whole machine only when the held part is its pivot body (the
  pivot is the machine's handle).
- **Costs**: the methods run between ticks; at rest nothing runs or is written. In the test
  profile a cart's move, copy and delete take 0.2, 1.0 and 0.04 ms natively (0.25, 1.3 and
  0.1 ms in wasm); a machine of 500 blocks 19, 69 and 3 ms (29, 96 and 6 ms); the tick after a
  copy of 500 runs the pass that roots it (2.5 ms; 5.4 ms).

**Stage 5's review** (three reviewers: a player and a builder, the project's rules, state and
cost; their tests are `machine_play.rs`, `machine_rules.rs`, `machine_state.rs`) changed:
- **Ropes aboard**: a rope whose every tie is on a body of the machine (a crane's stay) is
  copied and saved with it (and allowed in machine kinds); what hangs on a rope from it (a
  crane's load) comes along when the whole machine moves, as when a part of it is dragged.
- **A copy is made in its original's order** (its ids'): the solver solves joints in the order
  they were made, and made bodies first a hung loaded cart's copy broke 8 welds with gv's
  defaults. A copy's contacts still start cold: with gv's defaults (not the workshop's) a
  copy of a loaded cart on the floor breaks welds as its original rebuilt from its components
  does (open: a gv_physics primitive carrying contact warm-start impulses).
- **Refusals that are right**: a machine kind spawned with a body outside the workshop is
  refused whole (`outside`); a move out of the workshop names its parts in `outside`, not
  `blocked_by`; any i32 layer of a copy is refused as params with the way to go (it panicked
  on overflow); a pivot farther than 20 m (the distance) is refused; a copy beside a machine
  resting in a floor deeper than the tolerance (gv's defaults) is not refused for the floor.
- **`machine.save`** takes a package id only (a path wrote wherever it pointed), refuses a
  bundle unless `dry_run` (a bundle adds no kinds to the catalog), and keeps roles: names the
  file must make unique carry the role as `core.Name`, so a spawned kind's scripts find their
  parts by role.
- **Cost and quiet**: a sliding move of a machine checks each body against a grid of the
  boxes near it (1 024 blocks: 4.9 s to 0.13 s a call); a world at rest no longer writes
  `physics.Velocity` or `script.Script` (older than stage 5). The pass logs why members left
  (`log.tail {target: "machine"}`). The engine crates' docs name no game system, and the
  gv_physics primitives of the stage have their own tests (`crates/gv_physics/tests/primitives.rs`).
- No committed golden changed; the review's session digest (`GOLDEN_MACHINE_SESSION`) is
  pinned as the copy order made it.

## 6. Tool (`tool` plugin)

A **tool** is a body a hand holds that does work at its tip while the player holds `work`.
`tool.Tool { def, loaded: {kind: count}, progress, target?, working, note }`; resource
`tool.Kit { tools: BTreeMap<name, ToolDef> }` (state, from `tables/tools.json`).
`ToolDef { tip, reach, grip: {at, angle}, holds: {kind: capacity}, verbs: [Verb] }`; a grab
snaps the tool to its grip, so the tip is where the player expects. Each tick of work the
first verb that applies runs (its refusal is the tool's `note`). Verbs are stored as
self-describing JSON checked on write, so a new verb does not refuse old saves.

| Verb | Does |
|---|---|
| `load {kinds}` | takes a consumable body at the tip into the tool |
| `join {targets: touching \| stacked, uses: {kind: n}, makes: {kind, strength}, ticks, needs?: tag, effect?}` | uses up loaded consumables to join the two bodies at the tip: side by side on one layer, or stacked on adjacent layers |
| `unjoin {kinds, ticks, returns: loaded \| nothing}` | takes out (or cuts) the connector at the tip |
| `spawn {kind}` / `destroy {kinds}` | makes or removes a body at the tip |
| `signal {name}` | hands the work to the tool's own script: `tool_work {tip, layer, targets, loaded, holder}`, `tool_done` |

- The **torch** is an electrode holder: `load` clamps a `weld_rod` (shown on the tool),
  `join {touching, uses: {weld_rod: 1}, makes: weld, needs: weldable}` burns it into a weld
  while the arc effect runs. One hand is enough.
- The **screwdriver**: `load` screws, bolts and nuts; `join {stacked}` with a screw, or with
  a bolt and a nut (stronger); `unjoin` puts them back in the tool.
- A glue gun, a rivet gun or a bolt cutter is a row of the table. Moving things is the
  hand's job; a tool that moves is `signal` and Lua.
- **Input.** `use` stays on the press of F; `work` is a held control on the same key. A hand
  holding a tool ignores `use`, any other hand ignores `work`. Tool bodies and loaded
  consumables are not buildable (nothing is welded onto a torch).
- Agents drive a tool with `tool.use {tool, on}` (queued like hand input) or skip it with
  `joint.make`.
- The instant `welder` item and the self-applying `screw` go in the stage that lands these.
  The editor's Select / Axle / Motor / Fix / Rope are renamed **modes** there, so "tool"
  means one thing.

**As built in stage 7, part A** (the mechanisms; docs/systems/tool.md is the reference). One
plugin, three components (`tool.Tool`, `tool.Spent`, `tool.Shown`), one resource (`tool.Kit`),
two systems (`tool.work` 202, `tool.follow` 521), six methods (`tool.use`, `tool.load`,
`tool.info`, `tool.list`, `tool.kit`, `hand.work`; the game build: 232) and one engine
primitive, `Resource::SPARSE`. No golden changed: the core packages ship no tools table yet,
the kit is left out of images while it is empty, and the new columns are empty in every
existing world (the game's hash is still `e088bc4fc1fcad92`).

- **No Rust names a tool or a consumable.** The tests' welder, driver, cutter, maker and wand,
  their rods, screws, bolts, nuts and pellets are a test package's `tables/tools.json` and kind
  files. The torch, the screwdriver, their consumables, the old items' retirement and the
  editor's modes are part B.
- **`tool.Tool` has two more fields** than above: `left` (the ticks `tool.use` still asks for;
  0 for a hand's work) and `on` (`tool.use {on}`'s body), so an agent's work and a hand's are
  one state, both snapshotted. `tool.Spent {uses}` on a connector a join made is what
  `unjoin {returns: loaded}` gives back; `tool.Shown` is a loaded consumable drawn on its tool
  (the def's `shows`).
- **The kit is state, the table is not.** A world with an empty kit gets the packages' before
  its next tick and keeps it (a save keeps its kit; `project.new` starts again from the
  packages'). A table file is read whole: a bad row leaves the file out, with the reason, as
  materials and effects tables are; a bundle's table is left out.
- **Verbs as JSON**: `Verbs` is an array in JSON images and its JSON text in binary ones, with
  a stable schema, so the kit's layout names no verb (`verbs_are_self_describing...`). Every
  write checks the defs whole, including a join's limits as `joint.make` checks them.
- **The work, stated**: each tick the first verb that applies runs; another target starts it
  again; at the verb's ticks it is done through its method (`joint.make`, `build.delete`,
  `build.spawn`), `tool_done`, and the work ends (one weld per press). None applies: the note
  of the verb that got furthest (in the way > partly there > nothing), `tool_refused` when it
  changes. The press of F starts the work afresh, the release loses the progress, a dropped
  tool stops. `use` stays on the press of F; a hand holding a tool ignores it.
- **Signals go to the tool** (its script, and its machine's through the relay), not to the
  hand: `tool_started`, `tool_work` (a signal verb's every tick, with the verb's `name` in the
  data), `tool_done`, `tool_refused`.
- **`effect` is a stream** on the tool, on while the verb is worked; there is no one-shot effect
  for a verb done.
- **`tool.use` writes the tool's state at once** (not queued input: it is a world method, so a
  snapshot right after holds it) and the next tick works it; `ticks` defaults to the def's
  longest verb and the work ends sooner when a verb is done. `tool.load` puts consumables in
  without bodies, for scenes and agents.
- Measured in the test profile, native / wasm: no tool, `tool.work` 0.0002 / 0.0004 ms; ten
  hands each working a driver in every tick (a screw in and out, again and again), 0.31 /
  0.43 ms, 55 % of that small world's tick; `tool.follow` 0.005 / 0.007 ms. At rest nothing is
  written.

**As built in stage 7, part B** (the kit as files; tool.md, "The core kit"). The core package
ships `tables/tools.json` with two rows and six kind files; no Rust names any of them, and no
component, system or method was added for them.

- **The torch** (`torch`, key N): a 50 mm electrode holder whose body has `tool.Tool {def:
  torch}` and an `effect.Stream` of `arc` at its jaw. `load {weld_rod}` (one at a time, drawn
  in the jaw), `join {touching, uses: {weld_rod: 1}, makes: {weld, strength: 10}, ticks: 40,
  needs: weldable, effect: arc}`. The weld's `joint.Stress` is what strength 10 gives (10 N,
  bends up to 0.5 rad): it sags and snaps under load. The rod (`weld_rod`, key W) is a part of
  steel until it is loaded; loaded it is a count in the tool, not a body, so nothing can be
  built from it.
- **The screwdriver** (`screwdriver`, key S): `load {screw, bolt, nut}` (4, 2, 2), `unjoin
  {screw, bolt; 20 ticks; returns: loaded}`, then `join {stacked}` with a bolt and a nut
  (`bolt`, strength 40, 40 ticks) before a screw (`screw`, 16, 30 ticks). `screw` (key 0),
  `bolt` (O) and `nut` (U) are kind files of steel parts.
- **The old items went**: the `welder` and `screw` kind files and the code that used them
  (`build.use` knows anchors and motors only; a `screw` is the consumable now). A scene or a
  project that names a `welder` loads with the catalog's unknown-kind warning and the rest of
  it (`old_worlds_that_name_the_items_that_went_load_with_a_warning`); the hand's spawn keys
  moved from a Rust table into the kind files (`meta.kind.key`).
- **The starter kit**: a fixed shelf on layer 0 over the bench holds the torch, the
  screwdriver, three rods, four screws, two bolts and two nuts. That changed the start scene,
  so its hashes changed on purpose: the game's `--print-hash` gives `0309e6f0a56ea230` at 600
  ticks and `f260422a4cbeaa87` at 1200, natively and under node (`e088bc4fc1fcad92` and
  `10f10ee10536b841` before), and every golden of a session in the start scene changed with
  it: catalog's `WORKSHOP_HASH`, workshop's `GOLDEN_WORKSHOP_HASH` and `GOLDEN_ROVER_HASH`,
  body_state's motion digests, effect's "workshop start" row, effect_bounds' `GOLDEN_STATE`,
  `GOLDEN_COUNTED` and `GOLDEN_TOLD`, effect_seen's `GOLDEN_SESSION`, effect_state's digests,
  effect_stream_rules' session hash, power_golden's `GOLDEN`, and tool_state's
  `SESSION_HASH` (its world's kit holds the core tools next to the test ones). The checks
  that pinned the stage-4 hashes of the start scene went with it (agent-friction #150). A
  world without a tool keeps its kit empty and out of its image, so no golden of such a
  world changed (the showcase keeps `35190131dc6c1745`). The kinds fixture's room was written
  again over the new scene for the kinds it records (kinds_v0.json; kinds_v1_hashes.json lost
  the two retired kinds, its room hash is the scene's `2bdf22e2b50e6475`), and the registry
  text took the kind files' `key` and `kit` (registry_v1.txt). The shelf hangs over the right
  half of the bench on the kit's layer, so the workshop tests that drop parts on the bench kit
  or slam a hand onto it take it away first (`without_the_shelf`; with it there the same drops
  squeezed a gear 0.6 mm for three ticks, a run the new scene's other bodies changed).
- **What the hand showed**: a solid hand made a box-shaped kind (the tools and what they use,
  a block, a weight) as far off as its box's corners reach, out of its grab reach; it puts it
  2 mm off the box now (`Kind::reach`; `a_hand_makes_every_part_within_its_grab_reach`). The
  consumables are real steel parts of 0.4 to 1.7 g, lighter than the physics holds apart from
  a hand's 5 N: pushed at the bench they sink up to 3.4 mm, slammed up to 5.8 mm, and come
  out when the hand lets go (workshop.md, Known limits; the old 2 g screw item's bounds are
  held by the 4 g anchor now).
- **Player tests** (`tests/hand_tools.rs`, natively and in wasm): the torch from the shelf,
  loaded, welding two steel rods with F held (40 ticks, the arc on, sparks); wood refused with
  a note, nothing used; an empty jaw refused; two screws driven and one taken back; a bolt and
  a nut against a screw, broken under load (a rod_7 hung by one hole, pulled at its other
  end: the screw let go at 0.735 N, the bolt at 2.230 N); one hand holding a part while the
  other welds.
- **The editor's modes**: Select, Axle, Motor, Fix and Rope were the editor's *tools*; they
  are **edit modes** now (`apps/gravivarg/src/modes.rs`), so a tool is only what a hand holds.
  `editor.tool` became `editor.mode {mode?, strength?, click? | at? + layer?, shift}` in a clean
  rename (no alias: an old call answers METHOD_NOT_FOUND with `editor.mode` in `similar`, and
  `editor.state` says `edit_mode`, `edit_mode_help` and `points`; `mode` is still stasis or
  hand). Three modes are new, so every kind of joint has an editor action (principle 3):
  **Bolt** (B: where a part lies over one on the layer right behind it), **Slide** (S: the part,
  then where it slides to: a slide on what is behind its first point or on the board, travel
  from 0 to the second click) and **Spring** (G: the part, then the other end on a part or the
  board; relaxed, 2 N/m, 0.1 N·s/m). Each goes through `joint.make` with its checks; a refused
  click changes nothing and keeps the first point. A **strength** (`editor.mode {strength}`,
  the toolbar's field in Fix, Bolt, Slide and Spring; 0: never breaks) goes into what those
  modes make, as `joint.make {strength}` gives it, and `build.fix` took a `strength` too.
  The toolbar, the Modes menu, the status line and the help follow; the frame system is
  `editor.scene`. Undo takes each back. Tests: `tests/modes.rs` (the old `tests/tools.rs`),
  natively and in wasm; the method count stays 232. The toolbar has three rows now (the
  modes on one of their own): with eight modes beside the scale and the check it ran into the
  Inspector at the game's 1280 x 720 (`the_toolbar_keeps_clear_of_the_panels_in_every_edit_mode`
  in effect_look.rs). The toolbar is in one golden image, effect_look's `effects_seen`, which
  changed on purpose, and the rope's catalog doc ("made in the Rope mode") is in
  `tests/data/registry_v1.txt`; no state hash changed.

**Stage 7's review** (three reviewers: a player and a builder, the project's rules, state and
cost) changed, each with a test that failed first:
- **Energy is not created by a downhill bend.** The weight's part of a step (`to_the_bottom`)
  was made whole even when a spring on the side stretched by more than the fall gave: a rod
  welded to a post with a 20 N/m spring along it gained 9.4e-4 J over a session in the
  workshop, its weld never at rest. In a gravity, with a spring or a hand on the side, the
  weight's part is made only as far as it does not raise the energy of what pushes the side
  (joint.md, "How it moves"); with neither, and without gravity, a step is made as before,
  bit for bit (`joint_work.rs`).
- **The torch loads at its jaw.** A `load` verb may say where it takes from (`at`, in the
  tool's frame); the torch's is its jaw, the front end of its body, where the rod is drawn (it
  loaded at the tip, 30 mm out in the air). A consumable joined to anything (welded into a
  frame, on a pin, in a hand) is not taken: a tap of F with an empty torch pulled a weld rod
  out of a weld.
- **What a tool says reaches the player**: the status line shows the note of the tool in the
  local player's hand (`editor.state`'s `tool_note`); the notes name a seam a layer back
  ("hop back: Q"), a full screwdriver ("no room in the tool for 1 screw") and parts already
  fixed together, in words, not entity handles; the screwdriver is heard and seen while it
  works (`screw_drive`, a new effect: a ratchet loop and a fleck of steel now and then).
- **`tool.use` works in the game's gravity**: it holds a tool no hand holds still where it is
  until the work ends (`tool.Steady`); the quick start welded nothing in the workshop (the
  torch fell off the seam), and every `tool.use` test had run without gravity.
- **Two hands on one tool**: the work goes on while one of them holds `work` (the second hand
  stopped it in every tick).
- **A worked tool costs what is at its tip**: the work asked the physics world to sync and
  queried every body for every verb (nine passes over the world a tick); it keeps the bodies'
  boxes up to date with the bodies that moved (`Near`, runtime) and asks only those near the
  tip: ten screwdrivers worked among 1 000 resting blocks take 3.5 % of the tick, 71 % before
  (tool.md, "Cost").
- **`editor.mode` refuses what it cannot click**: a refused click leaves the mode, the
  strength and a slide's first point as they were; a layer off the board, a point drawn off
  the screen and a click off the screen are refused with a hint.
- **"Tool" means one thing in the API**: `build.catalog`'s `tool` flag is `item`
  (agent-friction #156), the editor's selection says `item` and `tool`; the docs lost the
  retired items and the dead links, and `tool.load`'s example loads a weld rod.
- **Open** (a redesign): a `touching` join makes a weld, drawn and named as one, whatever the
  tool (a glue gun as a row glues with welds); connectors described by data would fix it.
- Golden hashes changed on purpose, and no motion with them (body_state's and effect_state's
  motion digests held): the core kit's table (the torch's `load {at}`, the screwdriver's
  `effect`) is state (`tool.Kit`), so every world in the start scene changed. The game's
  `--print-hash` gives `ecd45cb717923e76` at 600 ticks and `2e12ffaa00c6df55` at 1200,
  natively and under node (`0309e6f0a56ea230` and `f260422a4cbeaa87` before); catalog's
  `WORKSHOP_HASH` and kinds_v1_hashes.json's room (`d42e9e048d47d4d3`), workshop's
  `GOLDEN_WORKSHOP_HASH` (`87b4f6e7f89e0561`, also effect_state's start-scene golden) and
  `GOLDEN_ROVER_HASH` (`db4235e8897ae37b`, also body_state's), effect_bounds' `GOLDEN_STATE`,
  effect_state's `rest` digests, effect_stream_rules' agent session (`a3fe84c8278c57b0`),
  power_golden's `GOLDEN`, and tool_state's `SESSION_HASH` (with `tool.use` holding its tools
  still and the welder's second weld at its own weld refused before it starts) changed with
  it; the registry text took `item` (registry_v1.txt). The shipped effects are 27. No golden
  image changed.

## 7. Docks, senses and power (`dock`, `sense`, `power` plugins)

**Dock.** `dock.Socket { host, local, dir, accepts: tag, reach, strength, on, plug? }` is a
socket on a body's edge (its own entity, drawn); `dock.Plug { tag, socket?, armed }` sits on
a small body. An armed plug brought within `reach` (4 mm) of a free socket that accepts its
tag, on its layer, docks: a `dock` connector with a Stress of `strength` newtons, so **pull
it and it comes out**. Later the same pair takes bodies by material tag (an electromagnet).

**Sense.** `sense.Watch { source: {component, pointer} | {joint: position | speed | force |
torque}, op, value, hold, signal: [rise, fall], sets?: {component, pointer}; state }` watches
one value (Tick 207) and, when it crosses, sends a named signal and can write the result
into a field of its entity. A button, a pressure plate, a fuse and a battery-low lamp are
watches, not code.

**Power.** Two-pole cables: a wire carries both poles, so a **net** is everything plugged
together, and everything on a net is in parallel.
- `power.Port { node }` on a socket that accepts `power`; a **wire** is a prefab kind: two
  plugs and a cable between them (`power.Wire {a, b}`, a rope).
- `power.Source { voltage, resistance, capacity, charge, node; volts, current }` (a battery:
  EMF falls as it drains), `power.Load { resistance, rated, node; volts, current }`,
  `power.Motor { k, resistance, rated, throttle, idle: hold | free, node; volts, current }`
  on a motor pin, `power.Switch { a, b, closed; current }` joining two nodes of a device.
- System `power.solve` (Tick 210): nets by union-find over docked wires and closed switches,
  in entity order; per net the bus voltage by Millman's theorem over sources and loads
  (back-EMF `k·ω` for motors); currents; batteries drain, or charge: a motor turned by hand
  is a generator, and a net without a battery still solves. Nets without conductance are
  skipped and resistances floored.
- **One motor.** `power.Motor` is the electrical side of a motor pin. On such a pin
  `power.solve` is the only writer of the pin's drive: speed `throttle × V/k`, a new
  per-pin gain `k²/R` (torque falls linearly to zero at the no-load speed), rewritten only
  when the speed moved by more than a slop so a stalled motor can sleep. Unpowered it holds
  (`idle: hold`, today's parked lock, the default: a winch keeps its load) or has no motor
  at all (`idle: free`, a generator). `build.motor`, the Motors mode and the hand's `use`
  set `throttle` there. The self-powered `motor` item is the same pin without `power.Motor`.
- `power_on` / `power_off` go to a device when its volts cross 10 % of `rated`; a watched
  switch sends `pressed` / `released` whether or not anything is wired to it. `use` flips a
  switch that has no watch (a rocker) and picks a switch before a motor pin; a button with
  a cap has to be pushed. `power.set {switch, closed}` writes the state; the tick sends the
  signal.
- Not modelled: series circuits (two batteries for twice the voltage), wire resistance,
  short circuits. A net is one bus.

**As built in stage 6, part A** (docks and watches; docs/systems/dock.md and sense.md are the
reference). Two plugins, three components (`dock.Socket`, `dock.Plug`, `sense.Watch`), three
systems (`dock.update` 205, `sense.update` 207, `dock.out` 531), nine methods (the game build:
222) and two effects (`dock`, `break_dock`: the table has 23). No golden hash changed.

- **A socket is an entity of its own** with a `host` part, drawn where its host's point is
  (from `build::follow`), of its host's machine (`machine::machine_of`). A dock is a
  `build.Fastener` of kind `dock` (a fixed joint, no contacts) with a `joint.Stress` of the
  socket's `strength` (and `strength` × 6 mm of torque), so it comes out by the stress rules
  of stage 4 and `joint_broke`; `dock.out` (right after `joint.stress`) says `undocked {why}`:
  `pulled`, `asked`, `broken`; `dock.update` says `off` and `deleted`.
- **Seating, stated**: the dock is made as the pair is (zero error); then once a tick its
  anchor on the plug moves 0.5 mm and its angle 0.1 rad toward the seat, so the solver draws
  the plug home at 3 cm/s at most: 3.5 mm in 7 ticks, the longest step 0.5 mm, nothing tied
  to it thrown.
- **Order, stated**: the pairs within reach sorted by distance, then plug, then socket (entity
  order), taken greedily: the nearest wins, a tie goes to the lower plug, then socket, and of
  two plugs racing for a socket the nearer docks. **No immediate redock**: a plug remembers
  the socket it came out of (`from`) and docks nowhere until it has left that socket's reach.
- **A hand pulls a plug out** of a socket of 2 or 4 N (not of 100 N); the dock reads up to
  6.8 N for a few ticks as the hand's body is stopped (the hand's own limit is 5 N), so a
  socket a little over 5 N can be jerked out.
- **`sense.Watch`** as above; a field is read through its JSON (a boolean is 1 or 0), a joint's
  force and torque from `joint.Stress.load` when it has one, else from the physics load. The
  relay brings a watch's signal to its entity's machine. In a binary snapshot the two forms of
  `source` are tagged (postcard cannot tell untagged forms apart); JSON keeps them untagged.
- **Quiet**: `physics.writeback` writes every pose in every tick, at rest too, so the three
  systems skip by the column versions they read plus the few poses they depend on (runtime,
  rebuilt after a restore). A world at rest with docks and watches writes nothing and reads no
  watch. Measured in the test profile, native / wasm: 100 docked pairs, 100 free sockets and
  plugs and 200 watches, asleep: `dock.update` 0.026 / 0.030 ms, `sense.update` 0.12 / 0.14 ms;
  50 docks made and 50 broken a tick and 100 watches flipping: 1.64 / 1.90 ms and 0.16 /
  0.21 ms.
- **Found and fixed on the way**: `dock.set {strength}` wakes the pair, as `joint.set` does (a
  plug asleep in a socket set weaker than its weight hung on); `sense.Watch` snapshots (an
  untagged enum in postcard failed to restore).

**As built in stage 6, part B** (power; docs/systems/power.md is the reference). One plugin,
six components (`power.Port`, `power.Wire`, `power.Source`, `power.Load`, `power.Motor`,
`power.Switch`), one system (`power.solve` 210), four methods (`power.info`, `power.nets`,
`power.set`, `power.wire`; the game build: 226) and two effects (`switch`, `power_spark`: the
table has 25). No gv_physics primitive was needed. No golden hash changed.

- **Every device stands between its node and one common return**, so a net is one bus: V by
  Millman's theorem over the sources (EMF behind a resistance), loads and motors (throttle t,
  back-EMF k·ω behind R). The EMF of a source falls as it drains: 85 % at a tenth of its
  capacity (linear from full), to 0 at empty below that. A wire is a rope with `power.Wire
  {a, b}` on it; a plug docked in a socket with `power.Port {node}` joins that node; a closed
  switch joins its two nodes. The nets are derived (a search in entity order, which also finds
  the **bridges**: the current of a wire or switch no loop runs through is what its side puts
  in; in a loop it is 0, not apportioned) and kept as runtime, never state.
- **One motor, as a DC motor.** On a pin with `power.Motor` the solve is the only writer of
  the drive. The rest of the net is a Thevenin source (V_o behind 1/g_o, the motor's own terms
  left out), so the lock gets a force-model velocity motor of target t·V_o/k and gain
  k²/(R + t²/g_o): exactly torque k·I for the speed the step ends at, with no lag of a tick for
  one motor a net. Measured: no load 6 rad/s at V/k, braked with 1, 2, 3 mN·m 4.5, 3.0,
  1.5 rad/s drawing τ/k, stalled 9/3375 A: the line, to four digits. Rewritten past 0.01 rad/s
  (or 0.1 % of the gain), so a stalled motor sleeps. `build.Anchor.motor` of a powered pin says
  only held or loose, written when that changes.
- **Powered** is |V| at a tenth of `rated` held 3 ticks; for a motor V is what the **rest of
  its net** gives it (found in this stage: a motor alone on its net, turned, had its own
  back-EMF across it and said `power_on`; a coasting winch whose wire was pulled said
  `power_off` two ticks late).
- **Switches, buttons, fuses** are a switch and a watch: a button's watch on its slide sets
  `/closed` and says `pressed` wired or not; a fuse's watch reads the switch's own `/current`
  (the tick before: the watches run first) and is **self-resetting** (it closes again after
  its hold and pulses while the fault lasts; latching is left for later). `use` flips the
  nearest switch no watch sets before it turns to a motor pin (an electric one's throttle:
  forward, reversed, off). A switch on a joint clicks where the joint holds its first body.
- **Quiet**: the solve keeps its nets while the ten columns it reads (read after its own
  writes) keep their versions, and does nothing while also nothing flowed and no motor's part
  turns. Measured in the test profile, native / wasm: none 0.0007 / 0.0013 ms; 100 nets at rest
  0.0051 / 0.0059; 100 lit 0.22 / 0.27; one net of 1000 devices 0.69 / 0.78, derived anew
  every tick 1.44 / 1.42; 100 nets whose switches all flip every tick 0.72 / 0.83 ms.
- **The workshop's drum winds without its rope pulling it back** (stage 1's winch): an electric
  winch runs at its no-load speed whatever it lifts; a load on a motor is a torque on its part
  (the DC test brakes the drums with self-powered motors held against them).

**As built in stage 6, part C** (the devices, as files; docs/systems/power.md, "The devices,
as files", is the reference). Five kind files in `packages/core/prefabs/kinds/` (`battery`,
`electric_motor`, `wire`, `button`, `lamp`, orders 180 to 220), one effect (`lamp_glow`: the
table has 26), no plugin, component, system or method; one field each in two replies
(`machine.info` `riders`, `effect.streams` `drive.glow`). No Rust names a device: a grep for
the five names finds none in `apps/gravivarg/src` or `crates/` (the motor tool item's
`"motor"`, `build::MOTOR_TORQUE` and the like are the stage 1 kit's).

- **Each is a rootless machine kind**: several bodies or sockets, no root (a device is no
  machine of its own; welded into a cart it is a member of the cart's). The catalog lists them
  with `machine.root: false`; the parts panel shows them among the parts (rooted kinds under
  Machines), spawns them whole and selects them as a machine.
- **A kind may be a tied set** (the general mechanism the wire lacked): a machine kind's bodies
  must be joined, now bound *or tied* (its ropes, and plugs that stand at its free sockets,
  which the first tick docks). The wire is two plugs and a rope with `power.Wire`; a cart
  saved with its wire docked holds the wire by its plugs at its sockets. The catalog's error
  for bodies that are not joined says so (`is not joined to`).
- **Riders** (the mechanism `machine.copy` and `machine.save` lacked): plugs docked in a
  machine's sockets, bound to nothing, on a rope that ties only the machine and such plugs (a
  wire with both plugs in it) are copied, saved and moved with it, cable and all; a wire with
  a plug elsewhere stays and its dock is `left`; a plug on no rope stays (part A's rule).
  The cart (`tests/devices.rs`): `machine.info` says five bodies (chassis, motor housing,
  battery, two wheels), `riders` the wire's two plugs; its copy runs on its own battery after
  one tick; its saved kind spawns wired, powered and running.
- **A lamp's look follows its power by data**: a stream's drive scales the opacity of its
  held glow by the drive's volume factor (as it scales a loop's volume); `lamp_glow` driven by
  `power.Load /volts` (scale 1/9) glows full at 9 V, dims as the battery drains (0.987 to 0.884
  over 10 s on a battery of 1.5 C), faintly as a generator's lamp (0.27). Light cast on other
  things is not modelled.
- **Found and fixed** (each with a test that failed first): part B's `hold` motor braked on
  a net with no source, so the electric motor (idle `hold`) could not be turned by hand as a
  generator (it turned at 0.018 rad/s; now 2.83 rad/s lights the lamp at 2.44 V); `build`'s
  `set_drive` renamed a kind file's motor pin "motor" (its role `pin` lost); riders, above.
- **Stated limits**: one socket a battery, so one battery feeds one device (a battery, a
  motor and a lamp cannot share a net: the run-down flow moves the wire from the lamp to the
  motor); the cable is a rope drawn straight between its plugs (it does not sag); a hand turns
  a wheel by circling it with `hand.turn` steps (the wrist holds the grip's angle).
- **Cost**: no new system. The riders are found when a machine method or an editor drag takes
  a whole (a pass over the sockets and the ropes, not every tick); the glow is read in the
  frame for held streams with a drive (one `World::get_json_at`, 0.27 µs, as a loop's drive).
  A world at rest with devices writes nothing (the dock, sense and power systems of parts A and
  B, measured there).

**Stage 6's review** (three reviewers: a player and a builder, the project's rules, state and
cost) changed, each with a test that failed first:
- **Energy is not created: the power is booked after the step.** `power.solve` (210) booked
  the currents with the speeds the step started at while the motor's drive is implicit in the
  step: a light rotor flicked to 10 rad/s and stopped by its generator's drive in one step lit
  its lamp for the whole tick (80 times the energy it had); a motor flicked past its speed
  charged its battery with 28 times what the flick gave. A second system, `power.book` (515,
  after the step), now books volts, currents, charges, speeds and the currents of switches and
  wires with the speeds the step ended at; `power.solve` keeps the drives, the powered states,
  the signals and the effects. Each skips only when running would write nothing. The power
  scenes' golden hashes changed (below); no other.
- **`power.wire` works with what the core package ships**: its `wire` is a whole wire (two
  plugs and a cable), which `kind` refused (a plug kind only) and `plugs` refused (a wire's
  ends). `kind` takes a whole-wire kind (by what its file holds: two plug bodies of the tag and
  one cable with `power.Wire`) and `plugs` the two plugs of a wire plugged in nowhere; the
  cable must reach. The refusal's hint lists the kinds that work.
- **A whole machine's shift takes its riders**: the hop of a wired cart (the editor's, the
  hand's, `machine.shift`) left its wire's plugs docked across layers; the cart drove with its
  plugs caught on what stood on the layer it left, and its copy and its saved kind had their
  plugs on the wrong layer (the copy's battery did not run it, the catalog skipped the kind).
  `build::shift_by` with `Rule::Bound` moves the riders with the group; a copy and a save put
  a rider on its socket host's layer.
- **A count at its largest no longer panics the tick** (`hold_on` saturates); **`dock.update`
  skips again at rest while a machine runs elsewhere** (the `joint.Stress` column, written by
  any loaded joint, made it run every pass: it now checks only the docks' limits then); **the
  lamp's base reaches its socket** (a docked plug hung 3 mm off it).
- **Rejected**: a stalled powered motor heard (the hum is the sound of turning; a second drive
  input would change every driven stream's schema and hash). **Open**: an electric winch draws
  no more lifting a load than lifting nothing (the drum winds kinematically, workshop.md; the
  fix, the rope's tension as a torque on the drum, changes stage 1's winch).
- Golden hashes changed on purpose: the power session's per-tick table the review recorded
  (now `tests/power_golden.rs`, committed for the first time with the values after the
  fixes: the power booked after the step and the lamp's base). No committed golden changed,
  and none of a scene without docks, watches or power (`tests/circuit_cost.rs`: the rover and
  rope scenes hash the same with the stage's plugins and without).

## 8. The use cases, composed

| Use case | Is |
|---|---|
| battery | prefab kind: a body, `power.Source` (9 V, drains), one power socket |
| electric motor | prefab kind: a housing, a motor pin on it with `power.Motor`, one power socket; plugged in it runs at a speed set by the battery's voltage and slows under load, unplugged it holds |
| welding torch | prefab kind: a body with `tool.Tool {def: torch}` and an `effect.Stream` for its arc; consumable `weld_rod`; the weld it leaves has a `joint.Stress`: it sags, then snaps |
| screwdriver | prefab kind: a body with `tool.Tool {def: screwdriver}`; consumables `screw`, `bolt`, `nut` |
| button | prefab kind: a housing, a cap on a sprung slide, `power.Switch`, a `sense.Watch` on the slide that closes it and sends `pressed`, two power sockets; pushed by a solid hand, a marble or a lever |

None of them is a line of Rust of its own.

## 9. Stages (each: tests natively and in wasm, docs, `cargo xtask check`, a commit)

0. Engine primitives. gv_physics on vendored rapier: joint load (the beam test), `Impact`
   event and the `impact` signal on request, `spring` joint, tight boxes of compound bodies
   and a box from a collider spec without a live body, one state-format bump (5).
1. Catalog registry and prefab kinds; the `body` plugin and the materials table, changing no
   behaviour; the plain bodies of the Rust catalog moved to prefabs. `body.copy` is not part
   of this stage: it arrives with `machine.copy` in stage 5 (both need gv_assets to capture
   live entities).
2. Effects, sound: play-at-a-point and new synth kinds (gv_audio), the `effect` plugin and
   its table, impact and destroy sounds from materials. Done in two commits (gv_audio, then
   the plugin). It added state (the materials' effect names, `body.Body.impact_threshold`,
   the colliders' thresholds), so the golden hashes changed; motion did not (effect.md,
   "Determinism"). Particle recipes are read, checked and counted only.
3. Effects, sight: the sprite pipeline (gv_render, gv_gfx), held loops (gv_audio), then
   particles, streams and loops in the `effect` plugin. Done in three commits. It added one
   component, `effect.Stream`, and no golden hash changed; the content (sparks, dust,
   shards, the arc) was tuned by looking at headless renders (effect.md, "Content").
4. `joint`: the connector vocabulary and `connected_set`, `joint.make`, stress and breaking;
   then bending. **Done, in three commits.** Part A (the vocabulary, `connected_set`,
   `joint.make`, `joint.info`, `joint.list`, `joint.connected`; §3, "As built in stage 4")
   added four kinds to `build.Fastener` and the component `build.BoardPoint`, so the golden
   hashes of worlds with a fastener changed by that fingerprint; motion did not. Part B
   (`joint.Stress`, the `joint.stress` system, `joint.set`, `joint.break`, `joint_broke`, six
   break effects) added one component and one system and changed no golden. Part C (bending:
   `yield_torque`, `bend_rate`, `max_bend`, `bent`, `joint.Bending`, `joint_bent`,
   `joint.set {bent}`, two bend effects) added one component and changed, on purpose, the
   golden of part B's own workshop as it is written with `strength` (a weld's `strength` now
   gives a yield torque, and `joint_broke` says why); part B's hashes are still asserted for
   that workshop with the welds' limits stated. No other golden changed in the stage's last
   two parts; part C added a golden of sags and a golden picture of a bent weld. The effects
   table went from 19 to 21 effects, and the tests that count it with it.
5. `machine`: gv_assets capture of an entity list, the gv_script relay; tracking, roots,
   scripts, move / shift / copy / delete / save; the editor's machine selection and the hop.
   Part A (the capture, the relay, the measurement that made a preload unnecessary, and
   `body.copy`; §5, "As built in stage 5, part A") added no component and no system and
   changed no golden. Part B (tracking, roots, scripts, the eight methods of `machine`; §5,
   "As built in stage 5, part B") added two components and two systems; it changed the
   `bound` rule (not through the ground) and so, on purpose, the digest of `connected_set`
   against the old functions (`CONNECTED_DIGEST`); no other golden changed and no motion did.
   Part C (move, shift, copy, delete, save, machine kinds, the editor's machine selection and
   the hop; §5, "As built in stage 5, part C") added five methods and no component or system,
   and changed no golden. **Done, in six commits** (part A four, part B one, part C one).
6. `dock`, `sense`, `power`: sockets and plugs, watches, the solver, one motor; battery,
   electric motor, button, lamp, wire. Part A (docks and watches; §7, "As built in stage 6,
   part A") added two plugins, three components, three systems, nine methods and two effects,
   and changed no golden; the tests that count the methods (213 to 222) and the effects (21 to
   23) count them. Part B (power; §7, "As built in stage 6, part B") added one plugin, six
   components, one system, four methods and two effects, and changed no golden; the counts
   (222 to 226 methods, 23 to 25 effects) and effect.md's Levels table follow. Part C (the
   devices as kind files; §7, "As built in stage 6, part C") added five core kinds, one effect,
   riders, tied kinds and two reply fields, and no component, system or method. No state
   hash changed; two goldens changed on purpose: `tests/data/registry_v1.txt` (the catalog
   of the repository's packages lists the five devices and counts `machines`; every other
   kind and the materials are as they were) and the first digest of `effect_bounds.rs`'s
   `GOLDEN_TOLD` (`effect.streams` rows gained `drive.glow`, the table `lamp_glow`; the
   state, the counts and the sprites are as they were). The tests that list the catalog or
   count the effects (26) follow. **Stage 6 done, in three commits** (one a part).
7. `tool`: the kit, verbs, torch + rods, screwdriver + screws, bolts, nuts; the hand's
   `work`; the old welder and screw items go; editor modes. Part A (the mechanisms; §6, "As
   built in stage 7, part A") added one plugin, three components, one resource, two systems,
   six methods (226 to 232: the tests that count them follow) and `Resource::SPARSE` in
   gv_core, and changed no golden. Part B (the kit as files; §6, "As built in stage 7, part
   B") added the core `tables/tools.json`, the torch, the screwdriver and four consumable
   kind files, took out the old welder and screw items, and laid the kit on a shelf in the
   start scene: the game's hash and every golden of a session in the start scene changed on
   purpose (listed there); no component, system or method was added for it. The editor's
   modes (§6, the same part) renamed `editor.tool` to `editor.mode` and added Bolt, Slide,
   Spring and a strength: no state hash changed; one golden image (the toolbar) and the
   registry fixture (the rope's doc) did.
   **Stage 7 done, in three commits** (part A; the kit; the modes). Part C, after them (a
   weld bends under work, not only downhill: §3, "As built in stage 7, part C"), changed the
   rule of a bend's step and added no component, system, method or event, and changed no
   golden.
8. Inspector read-outs, an agent session through gv-mcp over the five use cases, the system
   docs. **Done, in three commits.** Part A (c679909, the read-outs: what holds, strains, is
   powered, and why a tool refuses; editor.md "Read-outs") added no component or method of
   the simulation: the read-outs are derived in `editor.state`, the hints in the world are a
   Frame system (`joint.strain`), and `editor.breaks` (PostTick 950) keeps the selection's
   last break in the editor's runtime, not in the state; it changed no golden. Part B (2176fec, the five
   use cases through gv-mcp; agent.md) added `names` to a machine kind's `build.spawn` reply,
   fixed what the session ran into (agent-friction.md 164 to 178) and changed no golden.
   Part C (the system docs as built, this record's status and sums, ARCHITECTURE.md's table
   of plugins and orders, the friction log's open items in order; a docs test that every
   `<group>.<verb>` the system docs name is a method the engine has, or a listed name, that
   every link between the docs lands on a heading, and that ARCHITECTURE.md's table is what
   the engine registers) changed no code of the game and no golden. **ADR 0009 is implemented.**

## 10. Costs accepted

Measured again for the record in December 2026 (stage 8), in the test profile (the game's own
code at opt-level 0, its dependencies at 3), by the engine's per-system clock, natively; the
tests named hold bounds several times these, and the wasm numbers are in the system docs.

- Saves and snapshots made before this do not load (new components on every part, a new
  joint kind, physics state format 5). Every workshop golden hash changed, each time on
  purpose and said so in the commit; the game's hash is `ecd45cb717923e76`.
- rapier is vendored (`third_party/rapier2d`, one patch, recorded like sokol's).
- A threshold on every dynamic body (stage 2: a part that hits something is heard) costs
  about 5 % of `physics.step`: 4.4 % on the rover scene and 4.8 % with 85 ropes falling
  (medians; earlier runs 3.0 to 6.8 % and 4.6 to 5.4 %), against a budget of 3 %.
  `perf_the_thresholds_of_the_bodies` holds it under 8 %. The way to get it back is in the
  vendored rapier: keep a pair's threshold with the pair and add up its impulses only when a
  manifold carried one (agent-friction.md 79).
- The effect systems take 1.17 % of the rover scene's tick (best of five; median 1.24 %) and
  0.20 % with 85 ropes, against a budget of 1 %; `perf_effect_systems_share_of_the_tick`
  holds the median under 1.5 %. What is over is the memory of how the bodies moved when the
  tick began, which the whole-hit rule needs; it goes when gv_physics reports the speed a
  pair closed at (effect.md, "Cost"; agent-friction.md 80, 86).
- Streams, particles and loops (effect.md, "Cost"): fifty streams at 60 a second add
  0.047 ms to the rover's tick (0.94 µs a burst, 6.6 % of that tick; no budget was set, the
  test holds it under 0.1 ms); 4 096 particles take 1.34 ms of a frame (0.33 µs a particle);
  32 loops 0.023 ms and 32 driven loops 0.033 ms of a frame (a drive 0.30 µs).
- Twenty loops at their level budget with the loudest heap of hits on top peak at 0.729, 0.02
  under the knee of the limiter: the budgets of the one-shots (0.9 a frame) and of the loops
  (0.75) are separate, and their sum is left to the limiter.
- `body.apply` takes 0.11 % of the rover's tick and 0.07 % with 85 ropes (the write versions
  let it skip a pass that would write nothing).
- The hop changes for a held host: its pins and what sits on them come along. As built
  (stage 4) every layer change does this, also `build.snap` and `editor.layer`.
- `connected_set` (stage 4) builds an index of every connector of the world for each
  question: 3.49 ms for a chain of 1 024 welded parts (1.36 to 1.70 µs a member; 47 % of what
  `group_of` took there, 7.44 ms), and more than the old functions for a small set in a large
  world (0.35 against 0.18 ms at 128). No system asks it every tick; machines keep their own
  graph (`machine::Graph`).
- `joint.stress`: with 500 stressed welds awake 0.126 ms of a 6.4 ms tick (2.0 %), asleep
  0.049 ms, 0.0003 ms in a world without a Stress (`the_stress_system_costs_a_small_part_of_the_tick`).
  No budget was set.
- Machines (stage 5): a world without a root costs the track a look at its store versions
  (0.001 ms); at rest the follow looks at each root (0.008 ms for 100 roots) and nothing is
  written. A pass is the whole world's, about 3 µs a member: 100 machines of ten blocks whose
  middle welds break and are made again by turns in every tick (500 bodies leave or join a
  tick) add 3.4 ms a tick, a machine of 1 024 blocks cut in two and made whole by turns
  2.7 ms. No budget was set; an incremental pass (only the sets whose connectors changed) is
  the way down if many large machines change often (machine.md, "Cost").
- A new connector that is overloaded breaks four ticks later than it could (the quiet ticks
  of the rule against false breaks), and a blow of up to twice a limit passes (`hold: 2`).
- Bending: 500 welds that all bend in every tick take 2.41 ms of `joint.stress` (a tick of
  8.8 ms, 27 %) against 0.12 ms held under their yield torque (a tick of 6.6 ms): each step
  finds the side that turns, keeps it out of everything near it and writes the poses
  (4.8 µs a bending weld). `bending_costs_a_small_part_of_the_tick` holds 12 ms and 30 % of
  the tick (the share is the bound that does not move with the machine's load,
  agent-friction.md 142). No budget was set.
- Bends in series: the bends of a tick whose sides hold one another (a chain hanging on welds
  that all yield) are planned together and each body is moved once and checked once; what
  would push something into something is made one by one. A chain of n blocks bending in
  every tick costs `joint.stress` 5 to 6 µs a block: 0.34 and 1.50 ms at 64 and 256 blocks
  (turned side by side it was 10.4 ms at 128 and 39 ms at 256). One sagging weld among 2 000
  bodies at rest costs 0.029 ms (0.064 ms with a solid hand pressing 5 m away), 0.016 ms in
  an empty world. A test holds the 256 chain under 8 times the 64 chain and under 10 ms, and
  the sagging weld under 0.25 ms. What the bends keep for this (the joints by body, the
  groups, the boxes, the agreement of the physics world) is runtime only, built again after
  a restore. Bends that close a loop, or two that would turn the same piece, are made alone
  at the sum of their sides (joint.md, "Known limits"). The 512-block chain is the longest
  power of two the workshop holds as it swings to the gravity (577 blocks at most at 45°; a
  part past 10 m is removed).
- Bends paid by work (stage 7, part C): a tick in which a weld asks to bend reads what each
  solid hand touches and works out each step that would lift a side from the springs and
  hands on it, halved up to four times. 100 brackets bending up under their springs in every
  tick, a hand pushing another among them, cost `joint.stress` 0.97 ms of a tick of 2.27 ms
  (43 %), 1.2 times the same 100 welds bending downhill (0.83 ms of 1.74 ms); a test holds
  the share under 70 % and the ratio under 3. A world in which no weld asks to bend pays
  nothing for it.
- A weld made with `strength` gives at half its break torque: between half and 0.57 of it,
  it sags and holds; from there it sags for about a second and snaps. A weld that is to hold
  to its limit states `stress {break_force, break_torque}`. A blow over the yield torque
  dents a weld (no `hold` for bending). A weld just over its yield torque keeps its island
  awake while it creeps to rest: 8 s for one that ends at 60°, 50 s for one that ends at 14°,
  at 1 rad/s (joint.md, "Known limits").
- A chain of more than sixteen connectors in series made in one go (more than four with
  rapier's default solver) carries up to twice its static load while it settles, and breaks
  if its limits are within that: the author gives it limits of more than twice its load,
  states `quiet`, or sets the limits once it hangs still (joint.md, "Known limits"). A copy
  of a chain at rest carries its load from its first tick.
- Docks and watches (stage 6): no socket costs `dock.update` 0.0002 ms; 100 docked pairs, 100
  free sockets and 100 free plugs asleep 0.026 ms, and 1.14 ms with 50 plugged and 50
  unplugged every tick; 200 watches at rest 0.12 ms of `sense.update` (no watch read), 0.16 ms
  with 100 more crossing every tick. Nothing is written at rest (dock.md, sense.md).
- Power (stage 6): `power.solve` + `power.book` cost 0.0015 ms without a power component,
  0.010 ms for 100 nets at rest (open switches: the skip), 0.32 ms for 100 lit nets (solved
  twice a tick, so that energy is never created), 1.05 ms for one net of 1 000 devices, 0.83
  ms for 100 nets whose switches all flip every tick and 1.80 ms for the net of 1 000
  derived anew every tick; a test holds about ten times that. No budget was set. Several
  motors on one net see each other's back-EMF a tick late (exact for one motor a net).
- Tools (stage 7): ten tools worked in every tick cost `tool.work` 0.18 ms (42 % of that
  small world's 0.46 ms tick: each verb asks for its targets at the tip, about 18 µs a tool);
  a tool that is not worked costs nothing, and a worked one what is near its tip, not the
  world (tool.md, "Cost").
- Read-outs (stage 8): the inspector's read-outs of a selected rod of the rover cost
  0.098 ms a frame (13 % of the 0.75 ms tick; half of `editor.state` for each entity read),
  the world's hints for 63 welded beams near their limits 0.080 ms (0.49 % of the tick for
  each hinted connector), and a world at rest 0.0022 ms a frame for the hints (0.03 of looking
  anew): they are derived each frame from the state, never stored (editor.md, "Read-outs").
- Left for later, with the seam in place: bounce (restitution above 0), ropes that part,
  sockets that take bodies (magnets), a linear `power.Motor` (solenoid), a moving collider
  surface (conveyor belt), latching switches, series circuits, particle effects that scale
  anything but count and volume, **light cast by effects** (an arc glows as sprites and
  lights nothing; the seam is a light derived from the live records or the streams in the
  frame, never state), **particles that collide with the world** (a particle knows only
  the plane of its own burst: pieces fall through the bench; the seam is the record, which
  could carry more planes found when the burst is kept, still in closed form).

## 11. What the review changed

Four critics read the first draft against the code (engine, state, workshop fit, the brief).
- Joint load cannot be read from rapier's stored impulses: vendored patch and an analytic
  gate (§3). Impacts are a typed event, signals only on request (§4).
- Events only inside ticks (principle 5); signal relay as a gv_script hook instead of one
  forwarding pass (§5); effect recipes out of the state (§4); validation rules (principle 8).
- A machine is the bound set, not a hand-kept list; roots only hold scripts, pivot and name
  (§5). One connectivity function replaces three grouping rules (§3).
- Stress lives on the connector, hinges break by force only, unbreakable unless given a
  strength (§3). `body::apply` is a function so it works in stasis, and stage 1 changes no
  behaviour (§2).
- One motor: `power.Motor` drives the existing pin, and holds when unpowered (§7).
- Tool verbs merged into `join` / `unjoin`; the torch loads its rods; `work` and `use`
  routed by what the hand holds (§6). Docks and watches as generic mechanisms (§7).
- Kinds and tables are files, so a modder's copper rod needs no Rust (§1, §5).
