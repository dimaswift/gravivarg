# Workshop: depth layers, ghost hands, building tools (apps/gravivarg)

## Purpose

The game layer that multiplayer is built around: players build machines together on a board made
of **depth layers**, each with a **ghost hand**, out of parts and connection tools.

- `apps/gravivarg/src/build.rs` (`build` plugin): parts, anchor pins, fasteners, items,
  layer shifts.
- `apps/gravivarg/src/connect.rs` (part of `build`): **building by pointing** (axles, motors,
  fixings, ropes where you point; the editor's edit modes use it) and the workshop's **scale**.
- `apps/gravivarg/src/joint.rs` (`joint` plugin): **one vocabulary of connectors** (weld,
  screw, bolt, hinge, slide, spring, rope; dock reserved), made by `joint.make`, read by
  `joint.info`, and **one rule for what is joined to what** (`build::connected_set`); a
  connector with limits **carries a load and breaks** (`joint.Stress`, the `joint.stress`
  system, `joint.set`, `joint.break`, the `joint_broke` signal), and a weld **sags before it
  snaps** (`yield_torque`, `joint.Bending`, `joint_bent`): [joint.md](joint.md).
- `apps/gravivarg/src/hand.rs` (`hand` plugin): one hand per player.
- `apps/gravivarg/src/tool.rs`, `tool/` (`tool` plugin): **tools as data**. A body with
  `tool.Tool` works at its tip as its def in the world's kit (`tool.Kit`, from the packages'
  `tables/tools.json`) says: load a consumable, join, unjoin, spawn, destroy, or hand the work
  to its script; a hand holding it works it while F is held, an agent with `tool.use`:
  [tool.md](tool.md).
- `apps/gravivarg/src/body.rs` (`body` plugin): what every part is made of, and from that its
  mass, friction and look: [body.md](body.md).
- `apps/gravivarg/src/effect/` (`effect` plugin): what is heard and seen: a part that hits
  something and a body that is destroyed sound and look as their materials say (sparks,
  dust, shards: particles drawn as sprites), and an `effect.Stream` on an entity is an
  effect that runs (an arc that burns, a motor that hums): [effect.md](effect.md).
- `packages/core/scenes/workshop.scene.json`: the scene the game boots (bench, pegboard, a
  starter kit: gears, a rope, two anchors and a motor on the bench; on the shelf, layer 0,
  the torch, three weld rods, the screwdriver, four screws, two bolts and two nuts, each
  named: `torch`, `weld_rod_a`..`c`, `screwdriver`, `screw_a`..`d`, `bolt_a`/`b`, `nut_a`/`b`).
- The editor on top (`editor` and `project` plugins): hand mode (running) and stasis mode
  (stopped: move anything freely), Start / Reset, projects, and the UI panels:
  [editor.md](editor.md), [ui.md](ui.md).

It is game code on top of the engine: collision by layer is `physics.DepthLayer`
([physics.md](physics.md)), a hand is driven only by `input.Players`
([engine.md](engine.md#per-player-input-inputplayers-gv_engineplayers)). Everything is simulation
state in components, changed by tick systems or by API calls: snapshotted, hashed, replayable,
the same natively and in wasm.

The game binary boots `core:/scenes/workshop.scene.json` unless `--scene=` names another
(`gravivarg::configure`). The `core` package's own start scene stays the showcase
(`sandbox.scene.json`), which engine tests boot with engine plugins only;
`--scene=core:/scenes/sandbox.scene.json` shows it in the game (with the sandbox's player marker).

## Quick start (what an agent sends)

```
engine_launch {mode: "headless"}            # boots the workshop, paused
call build.state                            # parts, pins, fasteners with layers and positions
call hand.move {to: [0.15, 0.065]}          # player 1's cursor; the ghost hand follows
call hand.materialize {on: true}            # right button held: a physical hand
step {ticks: 2}
call hand.move {to: [0.15, 0.0465]}         # come down onto the wheel (it rests at [0.15, 0.02])
step {ticks: 30}
call hand.grab {on: true}                   # left button held: grip what the hand touches
step {ticks: 1}
call hand.state                             # grip.target, note "grab: 13v1"
call hand.move {to: [0.1, 0.16]}            # carry it
call hand.hop {delta: 1}                    # hand and wheel go to layer 1
step {ticks: 60}
screenshot
```

Every `hand.*` call only queues player input; it takes effect at the next tick. `hand.state`
reports `note`, the outcome of the hand's last action (`"snap: blocked by 7v1"`,
`"use: motor 49v0"`): read it after stepping.

## Building by pointing (axles, motors, fixings, ropes)

The simple way to connect parts, for agents and for the editor's edit modes in stasis
([editor.md](editor.md#edit-modes)): point at a part and say what to do. No tool or item to carry or
aim, no snapping between layers. Every call is refused, changing nothing, with the reason and a
hint when it cannot do what it says.
Every `build.*` method declares what it returns: `rpc.discover {"method": "build.rope"}` shows
it as `result`, `help("build")` in a program as Luau return types (the shapes after → below).

| Method | Params | What it does |
|---|---|---|
| `build.axle` | `at`, `part?`, `motor` false, `speed?` 0, `max_torque?` 0.2 | The part at `at` (the topmost there, or `part`) turns on an axle through it, on the body **right behind it** (layer − 1), or on the board when nothing is behind it. The axle goes through the part's only socket (a gear's bore, a wheel's or a drum's hub), else its socket nearest `at` within 12 mm (a rod's hole), else right at `at`. `motor: true` drives it; a new motor is **parked** (speed 0: it holds the part still until `build.motor` runs it). On a pin the part already turns on it only gives or takes the drive. → `{made: "axle" \| "motor", pin, part, host, pos, layer, note}` |
| `build.fix` | `at`, `part?`, `strength?` (N, as `joint.make`'s: it breaks over it) | Fixes the part at `at` to what it **touches** there on its own layer (a weld), else to what lies **behind** it there on any layer behind (a screw through the layers between, put where it goes through both when `at` is just off the one behind), else to what it touches within 12 mm on its layer (a weld; the bench too). Two parts that turn on each other (an axle) are refused with the `pin`: a fixing would stop it. → `{made: "screw" \| "weld", joint, bodies, pos, note, stress?}` |
| `build.rope` | `from`, `to`, `via` [], `slack` 0 | A rope tied at `from` and `to`, running over the `via` points between (a pulley at a boom's tip), taut plus `slack` m. A point is `[x, y]` (the topmost part there, else the bench or a side board, else a point of the board) or `{at, body}` (any other field is refused, and a point that fits neither form is named with the form it came closest to and where it fails). A rope that starts or ends on a **drum** winds on it. → `{cable, ties, length, hang, drum, note}` |
| `build.cable` | `cable`, `length?` \| `by?` | Reads a rope, or winds it in or out by hand (5 mm hanging at least, 1 m at most) |
| `build.motor` | `anchor`, `on?`, `speed?`, `max_torque?`, `throttle?` | Reads or sets a motor; `anchor` may be the pin or the part it drives. An electric one (`power.Motor` on the pin, [power.md](power.md)) takes only `throttle` (−1..=1); a self-powered one refuses it |
| `build.motors` | | Every motor: `{pin, part, kind, host, pos, motor, winds, power}` (`winds`: the ropes a drum winds; `power`: an electric motor's throttle, idle, k, resistance, rated, volts, current, speed, on, running; null for a self-powered one) |
| `build.workshop` | `scale?` | Reads or sets the scale (below) → `{scale, gravity}`: the gravity the steps run with (9.81 / scale with a scale, also at tick 0, before the first tick has applied a scene's scale) |
| `build.delete` | `entity` | A part, or a connector of any kind (a pin, a screw, a bolt, a weld, a slide, a spring, a rope) → `{deleted}`: it, and the ropes, pins, fixings and board points that went with it |

`build.fix`, `build.axle` and `build.rope` are the short forms of
`joint.make {kind: "weld" | "screw" | "hinge" | "rope"}` ([joint.md](joint.md)): they find the
bodies by pointing and then make the connector through the same code. Bolts, slides and
springs are made by `joint.make` only.

- **An axle joins two layers next to each other**: the part on layer `k` turns on the body of
  layer `k − 1` (a wheel in front of a chassis rod, a drum in front of a tower). A body behind
  it on a deeper layer only is refused with `behind` and `behind_layer` (move one of them next
  to the other); a part fixed to what it would turn on, or on a slide on it, is refused with the
  `fastener` that holds it, named by its kind ("3v0 is fixed to 2v0 (bolt 5v0): it could not
  turn"); a part that cannot move, or a pin that holds another part, is refused.
- **Motors** hold their speed with up to `max_torque` (the drive of Motor pins below). Positive
  speed is counter-clockwise. A motor at speed 0 that is on is **parked**: it locks its part at
  the angle where it stopped (its lock becomes a fixed joint), so a hanging load does not creep
  a winch round and a parked wheel does not turn, whatever the load: `max_torque` limits only a
  running motor. Off, the part turns freely. New motors made by pointing (`build.axle`, the
  Motor mode) start parked.
- **How to park** a motor: `build.motor {anchor, speed: 0}` once (or the Motors panel's Stop).
  It holds the angle its part was at when it became parked (from running, or from free with
  `on: true`). While it stays parked nothing moves that angle: reading it
  (`build.motor {anchor}`), parking it again or a new `max_torque` keeps it, so a program may
  read or re-park its motors every tick. A part turned in stasis (`editor.move`) is held at its
  new angle. `physics.joint` on a parked motor's lock says `kind: "fixed"` (no `position`); the
  held angle is its `physics.Joint` component's `fixed.angle`.
- **How still a parked machine is**: the crane below (scale 10) moves 0.09 mm on the bench while
  it hoists (its parked wheels within 0.0007 rad of their hold) and 0.008 mm in the 5 s its load
  swings after; then it sleeps. #56's crane (a short boom, the load on 3 cm of rope) moves
  0.17 mm while it hoists and 0.01 mm in the 5 s after; at scale 1 both move 0.001 mm then.
  A spring towards the hold was not enough: with the workshop's one solver iteration, rapier
  solves friction only after the bodies have moved, where the spring still pulled the wheels
  back towards a hold the load had pulled them off, so the crane skidded on held wheels:
  18.7 mm in 5 s (physics.md, Known limits). At scale 1 the drum still winds only a fifth of
  what it should (Known limits).
- **Ropes hold their length.** A rope is a rapier rope joint from the last point it runs over to
  where it ends (`build.Cable` on the joint's entity): slack when the ends are closer, a hard
  limit when they would be further apart. Its length is rewritten only when it changes by more
  than 10 µm (`JOINT_SLOP`), so a still rope lets what it ties sleep. It does not stretch under any load. The points it
  runs over act as pulleys without friction; it does not wrap around parts on its way (lay it
  over the points where it should bend). It is drawn as straight stretches in front of the
  bodies it ties.
- **A drum winds.** Tied first (or last) to a drum, a rope winds on as the drum turns
  counter-clockwise (2π × 9 mm a turn) and off as it turns clockwise, between 5 mm hanging
  (`MIN_HANG`) and 1 m of rope (`MAX_ROPE`). Put the drum on a motor axle for a winch; a drum
  turned by hand in stasis does not wind (the editor pays rope out instead).
- **The scale** (`build.Workshop {scale}`, `build.workshop {scale}`): parts behave as if they
  were `scale` times their size. Gravity is 9.81 / scale m/s², so a fall, a swing or a roll
  takes √scale times as long as it would for parts this small (Froude similarity: how a model
  is made to look like the real thing). The workshop scene runs at **10**: a marble dropped from
  10 cm lands after 27 ticks (0.45 s) instead of 9 (0.15 s). 1..=100; 1 is real gravity for parts this small; null leaves
  gravity to `physics.set_gravity`. Motor speeds and torques are not scaled.

### A crane on wheels (what an agent sends)

On a floor whose top is at y = 0 (the bench's top; clear a spot of the starter kit first):

```
call build.workshop {scale: 10}
call build.spawn {kind: "rod_11", pos: [0, 0.021], layer: 1}                   # chassis
call build.spawn {kind: "wheel", pos: [-0.05, 0.021], layer: 2}                # wheels in front of it
call build.spawn {kind: "wheel", pos: [0.05, 0.021], layer: 2}
call build.axle {at: [-0.05, 0.021], motor: true}                              # driven, parked
call build.axle {at: [0.05, 0.021], motor: true}
call build.spawn {kind: "rod_11", pos: [0, 0.071], layer: 0, rot: 1.5708}      # tower, behind
call build.fix {at: [0, 0.021]}                                                # screw: chassis + tower
call build.spawn {kind: "weight", pos: [-0.02, 0.021], layer: 0}               # counterweight
call build.fix {at: [-0.02, 0.021]}
call build.spawn {kind: "rod_11", pos: [0.04, 0.121], layer: 1}                # boom, at the tower top
call build.fix {at: [0, 0.121]}
call build.spawn {kind: "drum", pos: [0, 0.081], layer: 1}                     # winch on the tower
call build.axle {at: [0, 0.081], motor: true}
call build.spawn {kind: "weight", pos: [0.09, 0.014], layer: 3}                # the load
call build.rope {from: [0, 0.081], via: [[0.09, 0.121]], to: [0.09, 0.02], slack: 0.01}
step {ticks: 60}
call build.motor {anchor: <drum pin>, speed: 3}                                # hoist
step {ticks: 90}
call build.motor {anchor: <wheel pin>, speed: -4}                              # both: drive right
call build.motor {anchor: <wheel pin>, speed: 0}                               # both: stop, braked
```

A block or a weight may be spawned resting on the bench (`[x, 0.012]` for a block): their room
check is their box, not a circle around them.

`golden_a_crane_on_wheels_lifts_a_load_and_drives_off_with_it` (tests/connect.rs) runs it: the
load comes 3 cm off the floor, the crane drives 12 cm with it hanging and stays upright, nothing
is inside anything, and the hash (`227c7f0f567139a4`) is the same natively and in wasm.
`a_parked_motor_holds_its_part_still_under_a_load` checks the parked wheels and drum, and
`a_crane_parked_with_its_load_hanging_stays_put` #56's crane.

## Layers

- Layers are `physics.DepthLayer` indices `0..=7` (`MIN_LAYER`, `MAX_LAYER`). Layer 0 is nearest
  the board; layer `i` is drawn at z = `i × 8 mm` (`LAYER_SPACING`).
- Parts and hands touch only what is on their own layer. Bodies without a depth layer (bench,
  side boards, ceiling) are on every layer.
- Bodies on different layers act on each other only through a joint: a **screw** or a
  **bolt**, an **anchor pin** lock (a hinge), a **slide** or a **spring** between adjacent
  layers, a rope, a hand's grip; a **weld** joins bodies of one layer ([joint.md](joint.md)).
- A layer change is instant and checked (`build::shift`). It moves what the body **carries**
  (`connected_set` with the rule `carried`): what is fastened to it, the pins it hosts, the
  parts that turn on those pins and what is fastened to them, and so on outward; never the
  host of the pin a part turns on. Every one of them must fit where it goes, else the change
  is refused whole and names what is in the way (`blocked_by`). A lock or a grip does not make
  room: a part never lands on the body it was pinned to, nor on a hand that holds it and stays
  (both would be left inside each other once the lock or grip ends).
- The workshop is the square |x|, |y| ≤ 10 m (`BOUNDS`): cursors are kept inside it, nothing is
  spawned outside it, and a part that leaves it is removed with what hung on it (tick 180).
- A workshop holds at most 1024 parts (`MAX_PARTS`; a rope is 12): `build.spawn`, a hand's
  `spawn` and scene kits are refused beyond it. It holds at most 1024 connectors
  (`MAX_CONNECTORS`: pins, screws, bolts, welds, slides, springs and ropes; a used anchor or
  motor item frees its part and leaves a connector): beyond it an item, a tool's join,
  `joint.make` and the short forms are refused; the item stays and the tool keeps what it
  holds.
- `build.spawn {force: true}` puts a part into what is in the way, into 8 bodies at most
  (`MAX_FORCED_OVERLAP`): the tenth part forced onto one spot is refused with the nine in its
  way (`blocked_by`). A hand's spawn never forces; a scene kit is put where its scene says.

## Components

| Name | On | Fields |
|---|---|---|
| `build.Part` | a carried thing (gear, rod, wheel, rope segment, item) | `kind` (catalog; written by the spawn from the kind's name), `sockets`: part-local points that lock onto a pin |
| `build.Anchor` | a pin entity | `host` (body it is fixed to; none = the world, the pin is then a fixed body), `local` (pin position in the host's frame), `layer` (the layer it sticks into: host layer + 1), `motor` `{on, speed, max_torque}`, `lock` `{part, joint, socket}` |
| `build.Fastener` | a `physics.Joint` entity | `kind`: `screw` (layers in front of each other), `weld` (one layer), `link` (rope segments), `bolt`, `slide`, `spring`, `dock` (reserved); saved by position in that order ([joint.md](joint.md)) |
| `build.BoardPoint` | a fixed body without a shape | none: the point of the board a slide or a spring made without a second body is held to; made and removed with its connector |
| `build.Kit` | a scene placeholder | `kind`, `layer`: replaced by the catalog part at its `core.Transform2D` on the first tick (in stasis: in the first frame after loading). Never before the catalog is complete |
| `build.Cable` | a rope's `physics.Joint` entity (`build.rope`) | `ties` `[{body, local, board}]` (where it starts, the points it runs over, where it ends; `board`: a point of the board made for it), `length` (rope out, m), `drum` `{radius, angle}` (its start winds on a drum), `segments` (the entities that draw it) |
| `body.Body` | every part, rope segment and fixture | `material`, `volume?`, `friction?`, `restitution?`, `look?`, `impact_threshold?`: what it is made of; its collider's friction, its mass, its look and how hard a hit must be to be heard follow ([body.md](body.md)) |
| `effect.Stream` | any entity that should run an effect (none of the shipped parts or scenes has one yet) | `effect`, `on`, `strength`, `pitch`, `rate`, `offset`, `dir`, `drive?` `{component, pointer, scale, pitch, volume}`: while it is on, every tick emits the effect's particles at the entity's pose and every frame holds the effect's loop there; the only state of the `effect` plugin, read and never written by it ([effect.md](effect.md), "Streams") |
| `hand.Hand` | a player's hand | `player`, `layer`, `solid`, `blocked`, `angle`, `grip` `{target, joint, pin, mass, inertia}`, `note` |
| `hand.Scroll` | a wheel gesture in progress on a hand (only while it lasts) | `tick` of its last movement |

### Catalog (`build.catalog`)

| Kind | What | Sockets |
|---|---|---|
| `gear_12`, `gear_20`, `gear_32` | plastic (POM) spur gears, module 2 mm (pitch radius = teeth mm), 3.2 / 9.9 / 26.5 g | the bore |
| `rod_5`, `rod_7`, `rod_11` | steel perforated rods, holes at 10 mm pitch, 9.6 / 13.7 / 21.8 g | every hole |
| `crank` | crank arm, 40 mm throw, 20.8 g | pivot and crank pin |
| `wheel` | rubber wheel, radius 20 mm, 30 g | the hub |
| `marble` | glass marble, radius 8 mm, 5.4 g | none |
| `drum` | rope drum, radius 9 mm: a rope tied to it winds as it turns | the hub |
| `block` | wooden block, 24 × 24 mm, 6 g: a load, a spacer | none |
| `weight` | steel weight, 20 × 16 mm, 40 g: a counterweight or a load | none |
| `rope` | chain rope: 12 linked capsule segments, 96 mm, 8 g each (a rope that winds: `build.rope`) | the two ends |
| `anchor` | item: leaves a pin on a body or on the bare board | |
| `motor` | item: an anchor whose pin drives the locked part (3 rad/s, 0.2 N·m) | |
| `battery` | device (stage 6 C): 9 V, 1 Ω, 1800 C, aluminium, 20 × 32 mm, drains as it delivers | `terminal`, a power socket on top |
| `electric_motor` | device: a yellow housing 52 × 24 mm and a motor pin (`power.Motor`) on the layer in front: 6 rad/s at 9 V unloaded, 0.2 N·m stalled, slower under load, holds unplugged; a wheel, gear or drum locks on its pin as on the motor item's | `socket`, at its left end |
| `wire` | device: two brass plugs and a 150 mm cable (`power.Wire` on a rope): one kind of three tied entities | (two plugs) |
| `button` | device: a red cap on a sprung slide in an iron housing 24 × 12 mm (`power.Switch` + a `sense.Watch`): pushed 1.5 mm by a hand, a marble or a lever it closes and says `pressed` | `in` (left), `out` (right) |
| `lamp` | device: a glass bulb on a brass base, 90 Ω (0.1 A at 9 V); it glows as brightly as it is lit (`lamp_glow`) | `base`, at its side |

| `torch` | hand tool (stage 7): a welding torch, an electrode holder 50 mm long, red; `tool.Tool {def: "torch"}` and an `effect.Stream` of the arc at its tip. F at a weld rod clamps it; F held at the seam of two weldable parts that touch on its layer burns it into a weld in 40 ticks ([tool.md](tool.md), "The core kit") | |
| `weld_rod` | consumable: a 30 mm steel rod in its flux, 1.7 g; the torch holds one, drawn in its jaw | |
| `screwdriver` | hand tool: 45 mm, yellow; `tool.Tool {def: "screwdriver"}`. F at a screw, a bolt or a nut loads it (4, 2, 2); F held over two parts stacked on the two layers behind it drives a bolt and a nut (40 ticks), else a screw (30); F held at a screw or a bolt takes it out, back into the screwdriver | |
| `screw` | consumable: an 8 mm steel screw, 0.44 g | |
| `bolt` | consumable: a 10 mm steel bolt, 1 g; driven with a nut it holds 2.5 times what a screw does | |
| `nut` | consumable: a 6 mm steel nut, 0.37 g | |

The five devices are kind files of data only (no Rust names one: [power.md](power.md), "The
devices, as files"): rootless machine kinds that the parts panel lists among the parts, after
the rope (the items come last); `build.catalog` lists them after the motor. The tools and
their consumables (stage 7) are kind files too, and no Rust names one either: what a tool does
is its row of `tables/tools.json`; `build.catalog` lists them last, the parts panel in its
"Hand tools" section with the anchor and the motor. Spawned from the panel they come down in the middle of the view on the Layer slider's
layer, selected whole (a wire with both its plugs); a drag moves them whole. The kit stands on
layer 0, so the tests build on layer 2. Wired by a hand carrying a wire's plugs to their
sockets; a device a pull must not drag along is welded down (the toolbar's Fix). A cart with a
battery and a motor welded on and wired is one machine plus its wire (machine.md, "Riders").

Gears, rods and the crank are the cooked SolidCraft parts (`core:/prefabs/parts/*`); a test checks
the catalog's sockets against the cooked `*.part.json`, and another that the room `build.spawn`
keeps clear covers every kind's collider. The cooked parts are steel; the workshop makes its gears
plastic and its rods steel: the kind files of the gears and rods state the mass and inertia (the
cooked part's times 1410 / 7850 for POM gears, times 7850 / 2700 for steel rods cooked as
aluminium). **What a part weighs and how it grips is its body's**: every kind states a
`body.Body` (its material, the volume that gives this mass at the material's density, and its
own friction where that is not the material's), and `body.set {entity, material: "copper"}`
makes a rod a copper one: 8960 / 7850 as heavy, with copper's friction ([body.md](body.md)). A 147 g steel gear on a 3.3 g aluminium rod (45 to 1) was more than the solver could
hold apart: dropped on a rod, a gear_32 pushed it through the bench (Stability).

## The catalog is data

A part kind is a **prefab file**. Every `<package>:/prefabs/kinds/<name>.prefab.json` of a
mounted package is a kind called `<name>`; the sixteen kinds above that are one body are the
files in `packages/core/prefabs/kinds/`. Adding a kind is adding a file: no Rust, no rebuild.

```json
// packages/core/prefabs/kinds/gear_20.prefab.json: a kind made of a cooked part
{"doc": "Spur gear, 20 teeth, module 2 mm (pitch radius 20 mm); socket: bore",
 "meta": {"kind": {"order": 20, "radius": 0.0225}},
 "entities": [{"prefab": "core:/prefabs/parts/spur_gear.prefab.json",
   "components": {"body.Body": {"material": "pom", "volume": 7.0550386e-06, "friction": 0.5},
                  "build.Part": {"sockets": [[0.0, 0.0]]},
                  "physics.MassProps": {"mass": 0.0099476045, "inertia": 2.0942884e-06}}}]}

// packages/core/prefabs/kinds/block.prefab.json: a kind that is all in its file
// (shortened here: the file also writes out the collider bits and the damping)
{"doc": "Wooden block, 24 x 24 mm, 6 g: a load, a spacer, a cab; no sockets (...)",
 "meta": {"kind": {"order": 110, "radius": 0.017, "box": [0.012, 0.012]}},
 "components": {
   "body.Body": {"material": "wood", "volume": 8.571428e-06, "friction": 0.7},
   "build.Part": {"sockets": []},
   "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.012, 0.012]}}, "friction": 0.7},
   "physics.MassProps": {"mass": 0.006, "center": [0.0, 0.0]},
   "physics.RigidBody": {"kind": "dynamic"},
   "render.Visual": {"mesh": "builtin:/prim/box?w=0.024&h=0.024&d=0.007&bevel=0.0008", "material": "pm/wood"}}}
```

- **The file's name is the kind's name**: lower-case letters, digits and underscores, at most
  64, directly in `prefabs/kinds/`. `build.Part.kind` is written by the spawn from it (a file
  that states another kind there is refused).
- **`doc`** of the prefab is the kind's doc (the parts panel's tooltip, `build.catalog`).
- **The body**: a kind is ONE entity, with a dynamic `physics.RigidBody` and a
  `physics.Collider`, at the prefab's origin (no `core.Transform2D`, or the identity:
  `build.spawn`'s `pos` is the part's origin; an off-centre shape uses the collider's `offset`).
  It may nest another prefab and patch it, as the cooked kinds do. Every component is checked
  when the catalog is built, so a spawn of a kind that is in the catalog does not fail on its
  content. A file with several bodies, or with sockets (`dock.Socket` entities, free, on its
  bodies: [dock.md](dock.md#machines)), is a **machine kind** (bodies, their fasteners and
  pins, sockets, ropes between its bodies, a root and its scripts:
  [machine.md](machine.md#machine-kinds));
  `machine.save` writes one into a folder package. The catalog keeps the room per body, each on
  a layer relative to the spawn's, and `build.spawn` makes all of it or nothing (every body on
  its layer with room, and inside the workshop).
- **`build.Part.sockets`** on the body are the kind's sockets (part-local points, at most 64).
- **`body.Body`** says what the part is made of: `material` (a name of the materials table),
  `volume` (m³: the mass is the material's density × volume, so state mass / density; without
  one the `physics.MassProps` stand), and `friction` / `restitution` / `look` where the part
  differs from its material. The spawn applies it, so the body decides when the file's
  collider friction or mass say something else. A kind without one is the default material
  and keeps its components as written ([body.md](body.md)).
- **`meta.kind`** (all optional; an unknown field is an error) is what the workshop needs to
  know beside the body:

  | Field | |
  |---|---|
  | `order` | place in the toolbox (`build.catalog`, the parts panel); kinds without one come last, by name. Core's are 10, 20, ... 170 (the rope, made in code, is 130), so a mod can put its kinds between them |
  | `item` | `true`: an item (`item` in `build.catalog`; `tool` until stage 7's review, when "tool" came to mean a body a hand works). What using one does is code, by name: `anchor`, `motor` (the `screw` and `welder` items went in stage 7: the screwdriver and the torch are tools, [tool.md](tool.md)) |
  | `key` | the local player's key that makes one at the hand (`hand.spawn`): one character, `0`..`9` or a letter no other binding takes (`hand::RESERVED_KEYS`); two kinds with one key: the first in order has it |
  | `radius` | bounding radius about the origin, m: the room a new one needs is this circle, unless `bar` or `box` |
  | `bar` | `[x0, x1, r]`: the room is a bar of half-width `r` along local X from `x0 - r` to `x1 + r` (a rod) |
  | `box` | `[hx, hy]`: the room is this box about the origin, and the part may rest on what it touches (0.2 mm) |

  Lengths are metres, greater than 0 and at most 1 (`MAX_KIND_REACH`: the collider, the sockets
  and the room of a kind all lie within 1 m of its origin).
- **A kind that states no room gets one from its collider**: `gv_physics::collider_box` of its
  own collider at the origin (holes filled, as a spawn hardens it), i.e. `box` with the
  collider's half extents, turned with the part; when the collider is off-centre so is the box
  (`box_center` in `build.catalog`). Its `radius` is then the distance of the box's far corners
  from the origin. A file that states neither `meta` nor `build.Part` is a complete kind.
  The box is the room, not the body: a kind that is not a box is refused wherever its box
  would be in something, also where only a corner of the box is and the body itself would
  touch nothing (a disc fills π/4 = 78.5 % of its box, an L of two 20 × 5 mm arms 44 % of
  its 20 × 20 mm box). A round kind should state `radius`, a long one `bar`.
- **A later package replaces a kind of the same name** (load order: a mod after what it
  depends on). When the later file cannot be used, it is skipped and the kind below it stays.
  Kinds made in code (`rope`) cannot be replaced by a file. Imported bundles (bundles.md) add
  no kinds: like UI panels, the toolbox is not theirs to change. A bundle's
  `prefabs/kinds/*.prefab.json` is listed in `skipped` with that reason (it is still a prefab
  for `scene.spawn`), so a kind written with `bundle.write` does not vanish without a word.
- **A file that is not a kind is skipped**, with one warning (target `build`) that names the
  file and says why: not JSON, no body, several entities, a nested prefab or collider file that
  does not exist, a component the engine does not take (or `build.Kit`: a kind is not a
  placeholder), numbers that are not finite or out of range, a name that is not a kind name.
  It never panics, never holds up loading and never takes another kind with it.
  `build.catalog` lists them in `skipped` (`{file, reason}`), and `build.spawn` of such a name
  says `unknown kind` with `data.skipped`.
- **A kind whose volume gives no mass says so when it is spawned.** `body.Body.volume` of its
  material must be a mass physics takes (1e-9..=1e9 kg). Whether it is depends on the world's
  table (a material can be redefined), so the file is a kind all the same; a part of it keeps
  the mass of its `physics.MassProps` (or of its collider), and the spawn logs one warning per
  kind and reason (target `build`: "kind 'x': a part of it does not weigh what its file says
  in this world: density … × volume … is not a mass a body can have"); `body.info` of the
  part says the same in `problem`.

**How to add a kind.** Write `prefabs/kinds/<name>.prefab.json` into a package (core, or a mod
with `[dependencies] core`), start the game (or `assets.reload {}` in a running one: a new file
needs a rescan; an edited one is picked up by hot reload or `assets.reload {path}`), and read
`build.catalog`: the kind is there with its `source`, or its file is in `skipped` with the
reason. `scene.prefab_info {prefab: <source>}` shows the file. `build.spawn {kind}`, the parts
panel, `hand.spawn`, `editor.spawn`, `build.Kit` placeholders in scenes and
`editor.duplicate` all take it from the catalog.

**What stays in code** (apps/gravivarg/src/build.rs, catalog.rs):

- What the workshop makes of every part, whatever its file says (`build::spawn`): it puts the
  body on the spawn's depth layer (`physics.DepthLayer`), draws it there (`render.Visual.z`),
  writes `build.Part` (`kind` from the kind's name, `sockets` from the file), hardens it:
  soft CCD (`SOFT_CCD`) and an asset collider without holes (`solid`), and applies its
  `body.Body` (`body::apply`: friction, restitution, mass and look from its material).
- The checks of a spawn: bounds, layer range, the part limit, the room.
- The rope: twelve bodies and their links are built by `spawn_rope`, registered as the built-in
  kind `rope` (`source: "builtin"`).
- Behaviour that goes by a kind's name: items (`use_item`: `anchor`, `motor`), gear
  meshing (`gear_12`, `gear_20`, `gear_32` and their pitch radii), the drum (`drum` winds ropes
  at `DRUM_RADIUS`). The local player's spawn keys are the kinds' `meta.kind.key` (until stage 7
  a Rust table, `SPAWN_KEYS`). A mod that replaces one of these kinds keeps that behaviour; a
  new kind is a plain part (or, with `item`, something a hand carries as a tool without a use
  of its own, or, with `tool.Tool`, a tool whose row says what it does).

**The registry** (`catalog::Catalog`, reached with `build::catalog(app, method)`; Rust) holds
the kinds in toolbox order with a name index: name, doc, source (the resolved prefab or
built-in), package, sockets, the room per body, the item flag and the number of bodies. It is a
runtime resource like `gv_assets::Assets`: derived from the mounted packages, **not simulation
state and not in the state hash** (a snapshot or a save does not carry it; what they carry is
the parts, with their `build.Part.kind`).

- It is built when the packages are mounted and every kind file, with the prefabs and collider
  files it names, is loaded; and again when the packages are mounted again
  (`Assets::mount_generation`: a package enabled or disabled, `assets.reload {}`) or one of the
  files it was read from is read again (hot reload, `assets.reload {path}`): the kind files,
  the prefabs they nest and their collider files, those of skipped files too, so a kind whose
  nested prefab or collider file was broken appears when that file is mended. (A broken edit
  of a collider file keeps the version before it, assets.md "Hot reload", so the kind stays
  what it was; a broken edit of a prefab file takes the kind away until it is mended.) In
  between it does not change; inside a tick it never does.
- **Loading.** The kind files and what they reference are requested as critical content, and
  the `build` loading gate is closed while the catalog is not the one the mounted packages
  give. So no tick runs, and no `build.Kit` placeholder is expanded, before the catalog is
  complete: with synchronous IO it is built in the first frame, or by the first call that
  needs it; with asynchronous IO (the browser) the first tick waits for it like for any other
  content (`engine.wait_ready`).
  Until then `build.catalog`, `build.spawn`, `editor.spawn`, `editor.duplicate` and
  `hand.spawn` answer BAD_STATE "the part catalog is still loading" with the hint to call
  `engine.wait_ready`. The same holds for the materials table (the `body` gate, body.md): no
  part is made, and no placeholder expanded, before the world has it. The effects table (the
  `effect` gate, effect.md) is read before the first tick too. The parts panel asks again by itself (ui.md, "Panel documents": a
  read-once data source whose read failed is asked again).
- The catalog is the same natively and in wasm: the same kinds in the same order with the same
  numbers (the derived rooms are plain f32 arithmetic on the collider's box).

## Stability: nothing gets stuck in anything

The parts are 1–7 cm across and weigh 2–40 g under real gravity (9.81 m/s² at scale 1, a tenth
of it at the workshop's scale 10). At that scale a part that has fallen 2 cm moves a rod's width
(1 cm) per tick, and rapier's defaults let parts end up inside each other. These six things keep
parts apart ([physics.md](physics.md#small-fast-parts-what-keeps-them-out-of-each-other) has the
reasons):

- **The scene's settings**, `workshop.scene.json`: `length_unit` 0.05, `substeps` 8,
  `num_solver_iterations` 1, `num_internal_pgs_iterations` 4,
  `num_internal_stabilization_iterations` 8, `contact_frequency` 400. A workshop built in another
  scene needs the same `physics.Settings`.
- **Every part has soft CCD** (`physics.RigidBody.soft_ccd` = `SOFT_CCD`, 85 mm: a part at
  20 m/s is still stopped at what it is about to hit), and so has a solid hand.
- **No part goes faster than 8 m/s** (`MAX_PART_SPEED`, the system `build.top_speed` before each
  physics step), whoever set its speed (`physics.set_velocity`, a script, a throw): the
  direction and the spin are kept. Faster, a gear thrown at its neighbour went through the teeth
  (20 m/s, or two at 11 m/s each) and stayed 9 mm inside it.
- **Cooked parts are solid** (`{"asset": {"path", "solid": true}}`): rod and gear holes only
  take pins, so nothing can sit in them and two rods cannot lock into each other.
- **Masses the solver can hold apart.** Plastic gears and steel rods (Catalog): the heaviest
  part that can land on another weighs a few times what it lands on, not 45 times.
- **Nothing pushes much harder than a part weighs.** A solid hand is 0.1 kg and pulls with at
  most 5 N (below); a motor pin holds its speed with at most its `max_torque`.

`physics.overlaps` is the check: it lists the solid pairs that are inside each other deeper
than `min_depth`, measured on the shapes. What the tests assert, at `min_depth` 0.3 mm:

| scene | bound asserted (measured) | how long |
|---|---|---|
| the starter kit landing on the bench | < 1 mm (0.08 mm) | –; then everything is asleep |
| a pile of 86 marbles | < 0.3 mm (0.005 mm) | –; asleep |
| parts dropped onto the kit (the tool shelf over it taken away) | < 1.5 mm (0.44 mm) | one tick |
| a heap of 18 parts | < 1 mm (0.08 mm) | –; asleep |
| the same heap dropped onto the marbles | < 2.5 mm (0.09 mm) | –; asleep afterwards |
| a marble thrown at 15 m/s (it goes 8) onto a rod | it stops on the rod | – |
| a gear_32 dropped from 10–25 cm onto a rod_5 or rod_7 at scale 1, six spots | < 5 mm (4 mm); the rod stays where it lay (±0.5 mm; it used to go through the bench and was lost) | at most three ticks (2) |
| a gear_20 or gear_32 put on a rod_5, 7 or 11, at scales 10 and 1 | stays on the rod | asleep within 300 ticks (it used to rock for ever) |
| a gear_32 thrown at the gear_20 beside it at 20, 40 and 1000 m/s, or the two at each other at 11–20 m/s each | at most 8 m/s after a tick; nothing inside anything 300 ticks later (it used to stay 9 mm deep) | – |
| a hand pressing down on three stacked rods | < 3 mm at the hit (0.8 mm), < 1 mm while it presses (0.13 mm) | < 0.5 mm one tick after the release |
| a held gear pushed into the kit | < 5 mm at the hit (0.11 mm), < 1.5 mm while it pushes (0.1 mm) | gone after the release |
| a two-wheeled rover driving across the marbles and back | nothing above 0.3 mm at any of 16 checks | – |
| a wheel (30 g) resting on a rod_11 (21.8 g) | < 0.3 mm (0.005 mm); it used to rest 1.4 mm deep and could then not change layer | –; asleep |
| a hand pressing on the wheel or on an item, cursor far below the bench | < 3 mm at the hit (1 mm), < 1 mm while it presses (0.03 mm) | – |
| a held anchor (4 g) pushed at the bench (the screw item of 2 g, retired in stage 7: 0.6 mm) | < 3 mm at the hit (0.29 mm), < 1 mm while pushed (0.26 mm) | gone on release |
| a held screw, bolt, nut or weld rod (0.4–1.7 g) pushed at the bench | < 5 mm at the hit (up to 2.2 mm) and while pushed (up to 3.4 mm): lighter than a hand's 5 N can be held off (Known limits) | out within a tick of the release (< 2 mm: a weld rod 1 mm for one tick) |
| a hand slammed onto an item (4–20 g) from 15 cm, the tool shelf over it taken away | < 3 mm (1.4 mm); the item stays on the bench (it used to go through it and was lost) | at most two ticks |
| the same onto a screw, bolt, nut or weld rod (0.4–1.7 g) | none asserted (up to 5.8 mm, a nut); it stays on the bench and no part is lost | up to 36 ticks while the hand presses |
| a wheel held by a pin and pulled against a side board | < 1 mm; the hand rests (it used to bounce 2 cm at 15 Hz) | – |

### A rover on marbles (what an agent sends)

```
call build.spawn {kind: "marble", pos: [x, y], layer: 3}      # × 86: three rows over the bench
step {ticks: 150}                                              # the pile settles and sleeps
call build.spawn {kind: "rod_11", pos: [-0.12, 0.085], layer: 2}          # chassis, behind the pile
call build.spawn {kind: "motor",  pos: [-0.17, 0.085], layer: 3}          # one per end of the rod
call build.spawn {kind: "wheel",  pos: [-0.17, 0.085], layer: 4}
call build.use   {item: <motor>}                               # a motor pin on the chassis → entity
call build.snap  {entity: <wheel>, delta: -1}                  # the wheel locks onto the pin, on layer 3
...the same at x = -0.07...
step {ticks: 60}                                               # it comes to stand on the marbles
call build.motor {anchor: <pin>, on: true, speed: -5, max_torque: 0.02}   # both pins: it drives right
step {ticks: 160}
call physics.overlaps {min_depth: 0.0003}                      # count 0
```

The chassis is on layer 2 and passes behind the marbles; the wheels share layer 3 with them.
`golden_rover_on_a_marble_pile_hash` runs this there and back, natively and in wasm.

## Pins, locks and seating

- **Using an anchor or motor item** (`build.use`, a hand's `use`) leaves a pin where the item
  is. With a body under it on the layer behind (`layer - 1`), the pin is hosted by that body and
  moves with it; over the bare board it is fixed to the world. Two pins cannot share a spot.
- **Lock.** When a part arrives on a pin's layer with a free socket within 6 mm
  (`LOCK_TOLERANCE`) of a free pin, a revolute joint locks it on (a motor pin drives it). A part
  that leaves the pin's layer comes off. Deleting a pin frees its part. 6 mm is more than the
  offset between adjacent layers as the camera shows them: the layers are 8 mm apart in depth
  and seen in perspective, so one spot on screen is up to 5.2 mm apart in world x/y on two
  neighbouring layers (bottom corners of the board, top layers; 3.9 mm at the right end of the
  bench). A part lined up on screen over a pin of the next layer therefore locks, and goes
  straight down the line of sight. With several sockets or pins within reach the nearest pair
  locks first: nearest in world x/y or as the camera shows them, whichever is nearer (in a
  corner of the board a part lined up on screen over one pin can be nearer another pin 8 mm
  away in world x/y; it goes on the one it is lined up with). That first lock pulls its socket
  onto its pin. **A second pin takes the part only where the part's hole is**, held on the first
  pin: a pin up to 2 mm (`MESH_REACH`) from that hole gives, moves onto it and is listed in
  `nudged` (the hand's note says `a pin moved onto its hole`); a pin further away, or one that fits no hole, takes nothing (`locked` does not list
  it), as two joints that disagree would hold the part off one pin for good or pull it into its
  neighbour. Each socket and each pin locks once (a rod's holes are 10 mm apart). A pin pushed
  into a part that another pin holds (a hosted pin arriving) takes it the same way.
- **Seating.** A single part sent alone onto a pin (`hand.snap`, `build.snap`) is put with its
  socket exactly on the pin (the nearest pair, as above), at the nearest turn (up to ±15°, `SEAT_STEPS`) where it is clear of
  everything (less than 0.02 mm inside, `SEAT_CLEAR`): a gear's teeth find the gaps of the gear
  it will mesh with. The turn is looked for at whole degrees first, then in tenths of a degree
  down the slope from the whole degrees that nearly fit (two gears at their exact distance have
  half a degree of play, less than the step between whole degrees). Where no turn is clear (a
  part that rests against something) it is seated straight, or at the nearest whole degree,
  when it is less than 0.5 mm inside there; if no turn fits, the snap is refused and the part
  stays as it was. The seat used to be the first whole degree within those 0.5 mm, which left
  the teeth of two gears pressed into each other.
  "Fits" counts the parts of the pin's layer and the bodies on every layer: a part whose seat
  would be in the bench (a pin lower than the hole of a part that lies on the bench) is refused
  with the bench in `blocked_by`.
  A part carried along by `hand.hop` is not seated; it locks where it is and the joint pulls it in.
  Nor is a part with a second socket within 2 mm of a second pin once it would be seated on the
  first: it locks on both (the second pin giving onto its hole) and the locks pull it onto them
  over the next ticks (less than 0.2 mm off either pin after 30 ticks).
- **A pin never pulls a part into something.** A lock made on arrival (a carried part, a
  fastened group, a hosted pin arriving under a socket) pulls the socket onto the pin, up to
  6 mm. It is made only if the part moved that far, or else the pin's host moved the other way,
  is clear of the parts of its layer and of the bench; if neither is, the part arrives unlocked
  (`locked` does not list the pin). Only the first lock pulls; a second pin moves itself onto
  the hole or takes nothing (above), so two pins never pull a part into its neighbour.
- **Gears mesh.** Two gears on pins of one layer and one host (the board, or one body) turn
  together when the pins are the sum of the pitch radii apart (12, 20 and 32 mm: 32 mm for a
  12 and a 20) or up to 3 mm more (`MESH_LOOSE`). Measured with a motor on every pair of the
  catalog, either gear driving: full motor speed and the tooth ratio within 2 % all through
  that range. Closer, the teeth are pressed into each other and the train drags or stands
  still; further (up to 4 mm more, where the teeth no longer meet), only the tips of the teeth
  touch, and they can jam. A pin is put down by eye, so **a pin gives**: when a gear is seated
  (`snap`) on a pin that is a little too close to a pinned gear or a little too far from it,
  the pin moves, by 2 mm at most (`MESH_REACH`), to where the two mesh (to 0.2 mm or 2.5 mm
  more than the sum of the pitch radii, whichever is nearer). `build.snap` lists it in `nudged`
  and the hand's note says `the pin moved to let the gears mesh`. With gears on several sides
  (an idler) the pin goes where it meshes with all of them. Where no such spot is within reach
  the snap is refused and says why:
  `gear 9v0 cannot mesh with gear 7v0 from this pin: their pins are 29.5 mm apart, these two
  mesh at 32.0 to 35.0 mm, and a pin gives 2 mm at most`. A gear that comes to a pin another
  way (carried by `hand.hop`, a fastened group) is locked only if it meshes with the gears it
  reaches as the pin is; else it arrives unlocked.
- **Motor pins.** `build.motor {anchor, on?, speed?, max_torque?}` reads or sets the drive; a
  hand's `use` over a motor pin cycles on → reversed → off (an electric motor's throttle:
  forward → reversed → off; a switch within reach is flipped first, [power.md](power.md)).
  **An electric motor** is a motor pin with `power.Motor`: `power.solve` (Tick 210) is the
  only writer of its drive (a DC motor's: its speed and torque from its net's volts), so
  `build.motor` takes only its `throttle` and `build.axle` does not take its drive away. The drive holds its speed with
  whatever torque that takes up to `max_torque` (a force-model joint motor with a gain of
  100 N·m per rad/s, `MOTOR_GAIN`): a light rod is swung against its weight at the set speed,
  and a blocked part is pushed with `max_torque` and no more. Parked (speed 0), the lock is a
  fixed joint at the part's angle instead, with no torque limit. Setting a motor wakes a
  sleeping mechanism.
- **The top layer.** The pin of a host on layer 7 sticks out of the workshop (layer 8): nothing
  can be put on it and no hand reaches it until the host comes back down.
- **Groups.** What is joined to what is answered by one function, `build::connected_set`,
  under one of four rules (`fastened`, `carried`, `bound`, `tied`:
  [joint.md](joint.md#one-connectivity-rule-buildconnected_setworld-root-rule);
  `joint.connected {entity, rule}` reads it). Bodies joined by screws, bolts, welds, rope
  links, slides, springs or docks are **fastened**. A layer change moves what a body
  **carries**: its fastened group, the pins those bodies host, the parts on those pins and
  their groups; all of them or none.
  - **Holding a chassis and changing layer takes its wheels along**, still on their axles
    (before stage 4 of ADR 0009 it was refused: the wheel was in the way of its own host).
  - **Holding a wheel and changing layer pulls it off its axle**, as it always did, with what
    is fastened to the wheel; the chassis stays.
  - A group fastened to a fixed body does not move, and neither does one held to the board by
    a slide or a spring (refused with the board point). A chassis on a pin of the board comes
    off that pin and takes its own wheels along.
  - A set of more than 2 048 bodies or connectors is refused whole, never moved in part.

## Tools

What a hand carries to connect parts: **tools**, bodies a hand works at their tip while F is
held (`tool.Tool`, rows of `tables/tools.json`: [tool.md](tool.md)), and **items**, used up
where a hand uses them (`item` in `build.catalog`). In stasis the editor's edit modes make the
same connectors with a click ([editor.md](editor.md#edit-modes)).

- **Torch** (a tool, stays): F with its jaw at a weld rod clamps the rod; F held at the seam of
  two weldable parts that touch on its layer burns the rod into a weld in 40 ticks
  ([tool.md](tool.md#the-core-kit-the-torch-and-the-screwdriver)).
- **Screwdriver** (a tool, stays): F at a screw, a bolt or a nut loads it; F held over two parts
  stacked on the two layers behind it drives a bolt and its nut (or a screw) through them; F
  held at a screw or a bolt takes it out, back into the screwdriver. Two parts take one fixing
  at a point: a second within 7 mm of it is refused ("the two parts are already fixed together
  here").
- **Anchor / motor** (items, used up): see above.
- **Connector limit.** With `max_connectors` (1024) connectors in the workshop (pins, screws,
  bolts, welds, slides, springs, ropes) an anchor or a motor item is refused, by `build.use` and
  by a hand, with `data.connectors` and `data.max_connectors` and a hint to delete connectors no
  longer needed; the item stays and works once one is deleted. A tool's join is refused the same
  way by `joint.make` (its note says so) and keeps what it would have used.
- `build.delete` / a hand's `delete` removes a part (a whole rope for one of its segments) or
  a connector of any kind; connectors of a removed body go with it, and so does the board
  point of a slide or a spring.

## The hand

- A hand appears when its player first sends input and is removed when the player leaves
  (`hand.leave`, `input.player {leave: true}`). Players are stepped in id order.
- **Ghost**: it sits on the cursor and touches nothing. `hop` changes its layer.
- **Solid** while `materialize` is held, unless the cursor is inside a collider of the hand's
  layer (`blocked`, the ghost turns red; it appears as soon as the spot is free). A solid hand is
  a dynamic body (0.1 kg, radius 6 mm, no gravity) pulled toward the cursor by an implicit,
  critically damped spring (`FOLLOW_RATE` 70 rad/s, 490 N/m) limited to 5 N (`MAX_FORCE`). It
  pushes parts of its layer, is stopped by walls, and what it lets go keeps its velocity (a
  throw). It lifts about half a kilogram, ten times the heaviest part. It is that light and
  that weak on purpose: the solver settles a heavy body on a stack of light ones slowly, and a
  0.3 kg hand with 15 N hammered stacked rods 5–8 mm into each other.
- **Grab** (held): on the press, a solid hand grips the nearest dynamic body it touches (within
  4 mm) with a fixed joint, and a wrist spring (limited to 0.08 N·m) holds the grip angle. If it
  touches nothing, it takes the nearest free **anchor pin of its own layer** within 12 mm whose
  host can move: the hand jumps onto the pin and holds the host, a body of the layer behind, by
  a revolute joint. That is how a hand drags a part of the adjacent layer. Where the hand does
  not fit on the pin (a rod lying on the bench has its holes 5 mm above it, a hand is 6 mm in
  radius), it goes as near to the pin as it fits on the straight way from where it is, and
  holds the pin from there, like a handle (1.5 mm off for that rod).
- **Actions** (one tick each): `hop ±1` (the hand goes one layer with everything it holds, if it
  all fits: what the held part carries, and the whole machine when the held part is its
  machine's pivot body, [machine.md](machine.md#in-the-editor-and-the-hand)), `scroll ±n` (wheel movement: see below), `snap ±1` (what it holds goes to the
  adjacent layer alone and the hand lets go),
  `turn n` (the grip angle turns n × 15°, a quarter turn at most per action), `use` (apply the
  held item, else flip the switch or switch the motor pin under the hand; a hand that
  holds a tool, `tool.Tool`, ignores it), `spawn` (a catalog kind at a ghost
  hand, or beside a solid one, 2 mm off it by its shape's extent, so a grab takes it: below,
  above, right or left, the first with room), `delete` (the held part, else the connector under the hand).
- **Work** (held, F): the tool the hand holds (`tool.Tool`) works at its tip while `work` is
  held. The press starts the work afresh; each tick the first verb of the tool's def that
  applies there does a tick of work, and a verb done ends the work (press again for the next
  weld); **letting go loses the progress**, and so does a tool dropped while it works. A hand
  holding anything else, or nothing, ignores `work` ([tool.md](tool.md#the-hands-work)).
- **A tool is gripped by its grip.** A hand that grabs a body with `tool.Tool` puts it so that
  its def's `grip.at` is on the hand, turned by `grip.angle` from the hand; where that pose is
  taken by something else, it holds the tool where it touched it.
  A hand takes four actions a tick (`MAX_ACTIONS_PER_TICK`); more are dropped and its note says
  so.
- **The wheel hops one layer a gesture.** `scroll` movements at most 8 ticks apart
  (`SCROLL_IDLE`, 0.13 s) are one gesture; it hops at its first movement, the way that movement
  goes, and the rest of it does nothing. So a notch of a wheel is a hop, and so is a whole swipe
  on a trackpad or a touch mouse, which sends tens of small movements and goes on sending while
  it coasts (every tick with wheel movement used to be a hop: a swipe sent the hand and what it
  held across all layers). Only sign and timing count: what a device calls a notch differs a
  hundredfold between platforms (a slow wheel notch is 0.1 on macOS, 4 on Windows, 0.04 in a
  browser on macOS), so no amount can tell a notch from a part of a swipe. The gesture is a
  component on the hand (`hand.Scroll`), so snapshots and replays carry it.
- **A grip ends** when the grab is released, and when it no longer holds: the part or the pin
  left the hand's layer (another player or `build.snap` sent it away), or was removed. The note
  says why (`"grab: released (the part left this layer)"`). This is checked before a hand acts
  and again after all hands have, so no physics step runs with a grip across layers.
- **Held by a pin**, a part cannot be snapped onto the hand's own layer (`snap +1` is refused:
  the hand is in the way); `hop` takes it along, `snap -1` sends it further back.
- **The wrist gives way** past 143° (`WRIST_SLIP`): a held part that something else turns takes
  the grip angle along, and turns asked faster than a blocked part can follow are lost.
- Several hands work at once: two players can carry one rod, or one holds a part while the
  other screws it.
- Colour by player id (1 blue, 2 orange, 3 green, …); a ghost is translucent, a solid hand is
  opaque and casts a shadow.
- `hand.Hand` is data like any component: a layer written from outside (`entity.patch`, a save)
  is clamped to `0..=7` and a solid hand's body follows it. Items on a layer outside
  `0..=7` are refused.

### Devices (the local player)

| Input | Does |
|---|---|
| mouse | cursor: the point under the mouse on the plane of the hand's layer |
| right button (held) | materialize |
| left button (held) | grab |
| wheel | scroll: one hop a gesture, +1 / −1 by its first movement |
| `E` / `Q` | hop +1 / −1 |
| `X` / `Z` | snap +1 / −1 |
| `T` / `R` | turn +15° / −15° |
| `F` | pressed: use; held: work (the tool the hand holds works at its tip; letting go loses its progress) |
| `Delete`, `Backspace` | delete |
| `1 2 3` gears 12/20/32, `4 5 6` rods 5/7/11, `7` crank, `8` wheel, `9` rope, `B` anchor, `M` motor, `N` torch, `W` weld rod, `S` screwdriver, `0` screw, `O` bolt, `U` nut: each kind's `meta.kind.key` | spawn |

The binder (`hand::device_binder`) turns device state into `PlayerChange`s for the local player
and emits only on device activity, so an idle device leaves the player to `input.player`. It is
a function of the world and the devices and keeps nothing of its own: a restored snapshot with
the same device input gives the same state (test). When the hand changes layer under a resting
mouse, the binder sends the point where the same mouse ray meets the new layer; it knows that
the cursor is the device's because it is where that ray meets the plane of another layer, so a
cursor set through `input.player` / `hand.move` stays where it was put.

## API

`hand.*` methods are `host` + `mutates` + `no_rollback`: they queue input through
`input.player`, exactly what a device or a network peer sends. All take `player` (default 1).

| Method | Params | |
|---|---|---|
| `hand.move` | `to: [x, y]` | cursor |
| `hand.materialize` | `on` (default true) | hold / release the right button |
| `hand.grab` | `on` (default true) | hold / release the grip |
| `hand.hop`, `hand.snap` | `delta: ±1` | |
| `hand.turn` | `steps` (−6..=6, not 0) | 15° each: a quarter turn at most per call |
| `hand.use`, `hand.delete`, `hand.leave` | | |
| `hand.work` | `on` (default true) | hold / release work (F held): the tool the hand holds works at its tip ([tool.md](tool.md)) |
| `hand.spawn` | `kind` | |
| `hand.state` | `player?` | every hand: layer, pos, solid, blocked, grip, note, cursor, held |

`build.*` methods act at once (for agents, scripts and tests; players go through the hand).
One that succeeds syncs what it changed into the physics state before it returns: a part just
spawned is found by `physics.query_circle` without a tick, and a later call that is refused
has nothing left to sync and leaves the state hash as it was.

| Method | Params | |
|---|---|---|
| `build.catalog` | | kinds in toolbox order with `doc`, `tool`, `sockets`, the room they need (`radius`, `bar`, `box`: the half size of a block or weight, whose room check is that box, with `box_center` when it is not about the origin, `rope`) and where each comes from (`source`: its kind file, or `builtin`; `package`); `max_parts`, `max_connectors`, `max_forced_overlap`, `bounds`; `skipped` `[{file, reason}]` when kind files were skipped. BAD_STATE while the catalog is loading |
| `build.spawn` | `kind`, `pos`, `layer` 0, `rot` 0, `name?`, `force` false | refuses when something is in the way (`blocked_by`, and the hint says the room the kind needs; with `force` only when more than 8 bodies are), outside the workshop, when it is full, or while the catalog is loading. A block or weight may touch what it rests on (0.2 mm) |
| `build.use` | `item` | apply an item where it is → `{made, entity, bodies, consumed}`; refused when the workshop is full of connectors or the two bodies are already screwed together there |
| `build.snap` | `entity`, `delta: ±1` | move a body and what it carries one layer (its fastened group, its pins, the parts on them: Groups above; seats and locks) → `{moved, locked, released, nudged}` (`nudged`: pins that moved to let gears mesh); not a hand (`hand.hop`), not a connector (it goes where its bodies go) |
| `build.motor` | `anchor`, `on?`, `speed?`, `max_torque?`, `throttle?` | sets what is given and returns the pin; with no field it only reads (`build.state` lists motors too). A parked motor (on, speed 0) locks its part; one that stays parked keeps the angle it holds. An electric motor's `throttle` (−1..=1) is the share of its net's volts it is given ([power.md](power.md)) |
| `build.delete` | `entity` | part, pin, fastener of any kind or rope → `{deleted}`, with the ropes, pins, fixings and board points that went with it |
| `build.state` | | parts, anchors (lock, motor), fasteners (`kind`: screw, weld, bolt, slide, spring, dock), cables, scale, layer range |
| `build.axle`, `build.fix`, `build.rope`, `build.cable`, `build.motors`, `build.workshop` | | Building by pointing (above) |

`joint.*` (`make`, `info`, `list`, `connected`, `set`, `break`): every kind of connector by
one method, the load a joint carries, what is joined to what, and the limits a connector
breaks at: [joint.md](joint.md).

| Method | Params | |
|---|---|---|
| `joint.make` | `kind`, `a`, `b?`, `at`, the kind's own, `strength?` \| `stress?` | make a connector; with `strength` (N) or `stress {break_force?, break_torque?, hold?, effect?, quiet?, yield_torque?, bend_rate?, max_bend?}` it gets a `joint.Stress` and breaks over that load; a weld, a screw or a bolt with a `yield_torque` bends over it (a weld's `strength` gives one: half its break torque) |
| `joint.set` | `joint`, `strength?` \| `stress?` (null: no limits any more; `{}`: a gauge), `reset_peak?`, `bent?` | give a connector limits, change them or take them away; `bent` (rad) puts a bend where it says, 0 straightens it → `{connector, kind, stress}` |
| `joint.break` | `joint` | break it: the next tick removes a fastener or frees a hinge's part → `{connector, kind, over, hold}` |
| `joint.info`, `joint.list` | | with `stress` (limits, load, peak, count, `bent`, `bending`) on a connector that has one |

**Signals** a body's script can hear (`on_<name>(self, data)`, delivered at PostTick 900 of
the tick they are born in):

| Signal | To | Data |
|---|---|---|
| `joint_broke` | both bodies of a connector that broke (one when the other end is the board) | `{joint, kind, pos, a, b, force, torque, why, bent}`: the connector (a fastener is gone by then; a hinge's pin stays), its kind and point, its two bodies (null: the board), the load that broke it in N and N·m, why (`force`, `torque`, `bent`, `asked`) and how far it had bent ([joint.md](joint.md#the-system-jointstress-tick-530)) |
| `joint_bent` | both bodies of a weld, a screw or a bolt, in the tick it starts to bend | `{joint, kind, pos, a, b, torque, bent}`: said once for a bend, which ends after half a second without a step ([joint.md](joint.md#bending-a-weld-sags-before-it-snaps)) |
| `tool_started`, `tool_work`, `tool_done`, `tool_refused` | the tool (and its machine's scripts) | a tool's work begun, handed to its script, done, or refused with the note why ([tool.md](tool.md#signals)) |
| `destroyed` | a body marked by `body.destroy` | [body.md](body.md) |
| `impact` | a body that asked for it (`physics.Collider.impact_signal`) | [physics.md](physics.md) |

`body.*` (`materials`, `define_material`, `info`, `set`, `destroy`): what a part is made of
and its end with a signal: [body.md](body.md). `build.delete` is the silent removal.

## Systems

| Order | System | |
|---|---|---|
| 180 | `build.prepare` | the scale's gravity; kits → parts; remove parts that left the workshop; drop connectors and ropes whose bodies are gone, fasteners that are not what they say (one warning each: joint.md, "Hostile input") and board points nothing holds; keep hosted pins one layer in front of their host, free locks whose part left; drums wind their ropes and every rope joint gets the length that hangs from its last point |
| 185 | `body.apply` | bodies whose components were written raw get what their `body.Body` says (body.md: nothing to do while nothing was written) |
| 200 | `hand.update` | one hand per player, stepped from that player's input in id order; then grips that no longer hold are ended; a press of `work` starts the held tool's work, its release ends it |
| 202 | `tool.work` | every tool that is worked does a tick of work at its tip, in entity order ([tool.md](tool.md#systems)); returns at once while no tool is worked |
| 490 | `physics.sync` | |
| 495 | `build.top_speed` | no part goes faster than `MAX_PART_SPEED` (8 m/s) into the physics step |
| 496 | `effect.motion` | how the awake bodies move as the tick begins is remembered for the tick's hits (effect.md; runtime memory, no state) |
| 500–510 | physics | |
| 520 | `build.follow` | pins and fastener marks follow their bodies (a slide's rail lies along its travel, a spring's band runs between its ends); ropes are drawn along their ties; visuals at their layer's depth |
| 521 | `tool.follow` | what a tool holds is drawn on it (`tool.Shown`), at its pose; writes only what changes |
| 530 | `joint.stress` | every connector with a `joint.Stress` whose joint was solved in this tick gets its load, its peak and its count; one that has been over a limit for `hold` ticks breaks: a fastener is removed, a hinge frees its part and keeps its pin, `joint_broke` goes to both bodies, the break effect plays; a weld, a screw or a bolt whose torque is over its `yield_torque` moves its rest angle a step (`joint.Bending`, `joint_bent` when it starts, a creak for every 0.05 rad) and breaks at its `max_bend` (joint.md). Returns at once when the world has no Stress; a sleeping joint is neither read nor written |
| PostTick 890, 910 | `body.announce`, `body.remove` | bodies marked by `body.destroy`: the `destroyed` signal, then (after the scripts, 900) the removal through `build::delete` (body.md) |
| PostTick 880, 895, 920, last; Frame -950, -940, -10 | `effect.impacts`, `effect.destroyed`, `effect.streams`, `effect.collect`; `effect.sounds`, `effect.loops`, `effect.particles` | the tick's hits and destroyed bodies become bursts of their materials' effects, and every `effect.Stream` that is on emits at its entity's pose; a frame starts their sounds, holds the loops of the streams and feeds the particles to the renderer as sprites (effect.md). They write no state: the stream system reads its component and never writes it |

Between ticks: the `build` prefetcher brings the part catalog up to date with the mounted
packages and keeps the kinds' collider files requested; the `build` loading gate is closed
while the catalog is stale (The catalog is data). The `tool` prefetcher brings the packages'
kit up to date and gives a world with an empty `tool.Kit` the packages' tools; the `tool`
loading gate is closed until the tools tables were read ([tool.md](tool.md)).

## Determinism

- A hand reads nothing but its player's `PlayerInput` (cursor, held controls, actions) and the
  world. Device input, `hand.*` calls and recorded frames all arrive as the same per-player
  changes, so `input.record` → `input.replay` reproduces the state hash (test).
- Angles use `libm` sin/cos (the platform's differ between native and wasm); queries return hits
  in entity order.
- **Native == wasm**: the workshop tests run natively and as wasm under node
  (`cargo wtest -p gravivarg`, part of `cargo xtask check`), and five golden hashes must match
  on both: a gear train built with the hand (`dcd6ffef972030d4`), a two-player session
  (`76d1c13fd472e551`), the workshop scene with a carried wheel (`a2a2bb94df33643f`), the
  rover on a marble pile (`a07366b96eab8fdf`) and the crane on wheels (`227c7f0f567139a4`).
  (They changed when every part got a `body.Body` and the world its materials table, and
  again when the materials named their effects and every part's collider got its impact
  threshold; the motion did not: body.md, "Determinism", and effect.md, "Determinism".
  Stage 3 of the effects, particles, streams and loops, changed none of them: no shipped
  part or scene has an `effect.Stream`, and nothing drawn or heard is state. Stage 4 changed
  the four that hold a fastener, by the layout fingerprint of `build.Fastener` and by nothing
  else, which the golden tests show by putting the old fingerprint back into the saved bytes
  and getting `a2506c58421e5bce`, `4132a1657bbc2f18`, `db1c15156b21b05e` and
  `63c58f1af2ad5ba9` again; the gear train holds no fastener and kept its hash: joint.md,
  "Determinism".) Over
  MCP, `tools/agent/engine_e2e.py` runs a two-player session (two hands hold a gear each, mount
  them on a motor pin and an anchor pin, the train turns at the 12:20 ratio) on native nogpu,
  native headless and the wasm build under node, and requires equal state hashes. In Chrome (windowed web, WebGL2) the same calls give a world identical to native
  nogpu, entity by entity; the full state hash differs only by the device resource
  `input.State` (the canvas size and the mouse position derived from it), see Known limits.

## Tests

- `apps/gravivarg/tests/workshop.rs` (native and wasm, through the API only): a ghost hand per player;
  refusing to materialize inside an object; inertia, pushing, walls; grab, carry, pull, throw;
  two players carry one rod; collision only within a layer; hop with a held part, snap alone;
  locking on an anchor and coming off; seating of a snapped gear (regression); a seat or a lock
  that would put the part into the bench is not made (review regressions); grabbing a part
  of the adjacent layer by its anchor; the screwdriver's screw and the torch's weld (until stage
  7 the screw and welder items'); rope; wheel and motor; delete; a motor
  driving a gear train built only with the hand; record/replay hash; hands and grips in
  snapshots; the four workshop `golden_*` hashes; the workshop scene's starter kit; catalog sockets
  against the cooked parts; regressions: a held part never stalls the hand, layers written far
  out of range never overflow, the grip angle stays within one turn, a host changes layer with
  the part on its pin and neither lands on something (the one behaviour stage 4 changed: the
  rod with a gear on its pin was refused, "blocked by" the gear, and now takes it along), the
  sets of the golden scenes are what `group_of` and `rigid_set` gave (`tests/oracle/`), a grip
  ends when its part or pin leaves the hand's layer, a part
  never lands on a hand that holds it (also with a grip taken in the same tick), `hand.turn`
  takes a quarter turn at most and never panics, `build.snap` refuses a hand, the workshop's
  edge and part limit, a motor at speed 0 switches off, four actions a tick. Stability (each
  with `physics.overlaps` on every tick or at every check): the kit rests with nothing inside
  anything and falls asleep; dropped parts land on the kit and not in it; a fast marble stops
  on a rod; a marble pile settles; a rover drives over the pile and back (golden); a motor
  turns a light part against its weight and wakes a sleeping mechanism; a dropped gear stays
  where it lands; parts are solid and swept; a hand pressing on a stack does not crush it; a
  part pushed into the kit comes out again; a heap of parts settles on the bench and on the
  marbles; a heavy part rests on a light one and can change layer; a pressing hand stays out
  of what it presses; a held item pressed on the bench stays out of it; a hand slammed onto a
  item leaves it on the bench; a part held by its pin rests against a wall; a gear_32
  dropped on a rod at scale 1 leaves it on the bench (six spots); a gear on a rod falls asleep
  (two gears, three rods, three spots, scales 10 and 1); a gear thrown at its neighbour does not
  end inside it (six throws, the top speed after one tick); the top speed in gv_physics
  (`a_top_speed_slows_only_what_is_faster`: direction and spin kept, slow, fixed and missing
  bodies untouched, a velocity written as a component capped too). Review
  regressions: a hand takes a pin that is close to the bench (and drags, sets down, takes it
  again); a part lined up on screen over a pin of the next layer locks (four screen spots, the
  cursor taken from the mouse ray); in a corner of the board, lined up on screen over one pin
  with another 8 mm away in world x/y, a gear (`build.snap` and the hand's `Z`) and a rod's end
  hole lock onto the pin they are lined up with; the nearest hole of a rod goes on the pin (also
  over two pins, both holes on their pins 120 ticks later, nothing stuck); a second pin locks only
  on its hole (five offsets of the second pin, through `build.snap` and the hand: within 2 mm it
  gives and is nudged, further it takes nothing and stays where it was, the rod never turns or
  ends inside its neighbour); a pin that fits no hole does not take the rod (four layouts, the
  locks and the nudged pins, every lock on its hole 30 ticks later, the rod spun: free about
  one pin, held by two); the device
  binder keeps nothing outside the world (a hop after a restored snapshot moves the cursor along
  the mouse ray, three runs with one hash). Devices: one session with mouse and keys only, every
  binding of the table above (right and left button, wheel, `Q E`, `Z`, `X` with the wheel held,
  `T R`, `F`, `Delete`, `Backspace`, every kind's spawn key, eighteen), run twice from one snapshot and
  replayed from its recording with one state hash; the wheel hops one layer a gesture (small
  movements, a long swipe, notches of every size and 8 or 9 ticks apart on either side of the
  idle limit, a snapshot in the middle of a gesture, a held part). Gears:
  three pairs with the second pin from 1.5 mm too close to 4.4 mm too far (the pin stays or
  gives, the seat is clear of the neighbour's teeth, the train runs at full speed and the right
  ratio with nothing stuck); the refusals with their distances; an idler between two gears; no
  lock for a carried gear that would jam; the review's hand-built pair 31.5 mm apart. Limits:
  a forced spawn goes into 8 bodies at most (nine gears on one spot, the tenth refused, the
  pile comes apart in ordinary ticks: nothing inside anything within 1200 ticks); pins, screws
  and welds up to 1024 (the screwdriver's screws and the torch's weld counted among them, a
  snapshot taken at the limit and loaded after a delete restores it), then every item and tool
  is refused (API and hand, an anchor, a motor, the screwdriver, the torch and a hand's torch;
  with the connector count, the limit and the hint to delete some; the tools keep what they
  hold) until one is deleted; no second screw through two bodies at one point (with the screw
  that is there and its own hint). A refused spawn, a refused snap and a refused use of a part
  that is no item (until stage 7: a welder with nothing to weld) leave the state as it
  was (the hash right after it, and hashes and poses 240 ticks later, against a run without it;
  the next body made by a forced spawn or by `entity.spawn` on a reused entity index); the room
  `build.spawn` keeps clear covers every kind's collider (the welder's square once, a bolt's
  box now); a part is in the
  physics state when `build.spawn` returns.
- `apps/gravivarg/tests/kinds.rs` (native and wasm): the catalog against what it made before
  it was data. `tests/data/kinds_v0.json` was recorded from the Rust catalog (`CATALOG` and its
  builders, before they were removed) by the ignored test `record_kinds_v0`: for each of the 17
  kinds every component of every entity of three spawns (a turned one, a named one, one at a
  pose of negative zeros) with the state hash after each, the hash 3 ticks later, hash and pose
  after a 90-tick fall onto a floor; the `build.catalog` reply; and `build::spawn_blockers` of
  every kind on a 49 × 17 grid over the workshop's start scene at three rotations on two
  layers, with that scene's state hash (its `build.Kit` placeholders expanded). The tests make
  all of it again and compare as JSON text (which tells -0.0 from 0.0): `build.catalog` must
  be the recorded reply plus `source` and `package`. Since the parts have bodies the
  comparison is made without each entity's `body.Body`, which is checked on its own (one per
  part, a material of the table, density × volume the recorded mass within 1e-7 of it, the
  friction the recorded one), and the state hashes, which the bodies and the table changed,
  are compared with `tests/data/kinds_v1_hashes.json` (ignored test `record_kinds_v1_hashes`);
  `kinds_v0.json` itself is untouched.
- `apps/gravivarg/tests/kinds_data.rs` (native and wasm): the same against the old code
  itself (`mod old`: the Rust catalog, its builders and its room check written out again),
  kind by kind, over a grid of places of the room check and over runs of the workshop scene;
  a mod's kinds and material without Rust; hostile kind files and hostile tables skipped one
  by one; a table that states a material twice; 500 kind files; rooms derived from
  colliders of six shapes (never let into a body; the box, not the body); a kind whose volume
  gives no mass; a block and a roomless bracket against a rod's round end; the registry as
  text (`tests/data/registry_v1.txt`), the same natively, in wasm and after a remount.
- `apps/gravivarg/tests/agent_view.rs` (native and wasm): what an agent meets: `rpc.discover`
  of `body` and `build`, the catalog and a spawn of every kind with its `body.info`, a script
  that defines a material and a part that hears its end, the kit, the panel, the editor and
  the hand on the catalog, a project round trip, a bundle's kind file and table file listed
  as skipped with the rule, reads that leave the state hash alone.
- `apps/gravivarg/tests/body.rs`, `tests/body_state.rs` (native and wasm): bodies and
  materials (body.md, "Tests").
- `apps/gravivarg/tests/catalog.rs` (native and wasm), with packages written into a temporary
  folder: a kind file with no `meta` and no `build.Part` is in `build.catalog` (last, with the
  box of its off-centre collider, the numbers as literals), spawns as a part on its layer,
  hardened, is refused where its box reaches into a block and accepted where a box about its
  origin would not be, turned with the part, is spawned, picked up, carried and dropped by a
  hand; a later package replaces a kind (room and collider of the new one), a broken file of
  its leaves the kind below alone, enabling and disabling packages rebuilds the catalog; 31
  files that are not kinds are each skipped with one warning that says why, the other kinds
  are all there, the workshop loads to its usual state hash and runs; a kind follows its file,
  the prefab it nests and its collider file when they are read again, a broken one takes the
  kind away and a mended one brings it back, also when it was broken from the start (a broken
  edit of a collider file keeps the kind as it was); with asynchronous IO that keeps the kind
  files back (an asset cache that starts empty, as in the browser) nothing ticks, the
  placeholders of the scene wait and `build.catalog` / `build.spawn` / `editor.spawn` /
  `hand.spawn` say "still loading" with the `engine.wait_ready` hint, then the catalog and the
  world are those of synchronous IO (the start scene's recorded hash; the same hash after a run
  of 45 ticks with `--ticks`); without packages the catalog is the rope.
- `apps/gravivarg/tests/connect.rs` (native and wasm): the scale (a marble falls 10 cm in
  √10 times the ticks at scale 10, measured against scale 1); an axle through a wheel on a rod
  turns it, a motor drives it; an axle through a rod's hole and on the board when nothing is
  behind; refusals with their reasons (a body two layers behind, nothing there, a pin holding
  another part); fix screws through layers and welds what touches; a drum on a motor winds a
  rope in and lets it out, clamped at 5 mm hanging and at 1 m; a rope goes with what it is tied
  to and is refused where it holds nothing; a rope swings a load without stretching and a
  snapshot keeps it; a block spawns resting on the bench and is refused 1 mm into it; screws
  that land just off a rod's edge go where they pass through both; a wheel cannot be fixed to
  the rod it turns on; deleting a load deletes its rope; a parked motor holds its wheels and drum
  still under a hanging load, and reading, re-parking or a new torque limit leaves its hold
  (the same hash as a crane left alone); #56's crane, parked with its load hanging, stays put
  and its wheels at their hold; the crane on wheels (golden).
- `apps/gravivarg/src/build.rs` (unit, native and wasm): the seat search on made-up depths
  (nearest clear turn, a dip between whole degrees, the fallbacks, the bound on turns tried).
- `tools/agent/engine_e2e.py` (`cargo xtask test mcp`): the session above over MCP.
- `tools/agent/workshop_e2e.py` (`cargo xtask test mcp`): the five use cases built in the
  workshop through gv-mcp (agent.md, "Building the five use cases"), nogpu, node and headless.

## Known limits

- **The state hash includes the device.** `input.State` (keys, mouse, viewport size) is hashed
  simulation state. Two machines with different window sizes have equal worlds and different
  hashes. Netcode has to compare (and synchronize) the state without the local device resource.
- **A hand is a CCD bullet only while it holds nothing.** rapier's CCD sweep ignores joints with
  `contacts_enabled: false` and takes the other body at its end-of-step pose, so a bullet hand
  was stopped by the part it carried (physics.md, Known limits). While it holds a part, the hand
  and the part rely on soft CCD (which knows the grip joint) and on the 8 substeps; fixed walls
  stop it either way.
- **A hard hit squeezes for a moment.** A part thrown or pushed into others is up to a few
  millimetres inside them for one to three ticks and is pushed out again (the table under
  Stability); a hand that keeps pressing keeps up to a millimetre of squeeze. Nothing stays
  stuck.
- **A hand pressing at full force rests up to 1.5 mm above what it presses** (0.3 mm over the
  wheel, 1.3 mm over a small item). The pull is one velocity change per tick, which the
  eight physics steps of the tick then take back; a force spread over the steps would need a
  force component in gv_physics.
- **What the hand tools use is lighter than a hand's force.** A screw (0.44 g), a nut
  (0.37 g), a bolt (0.99 g) and a weld rod (1.7 g) are real steel parts, under the masses the
  solver holds apart from a 0.1 kg hand pushing with 5 N (physics.md, mass ratios): held and
  pushed at the bench one sinks up to 3.4 mm into it while pushed, and a hand slammed down on
  one holds it up to 5.8 mm deep for up to 36 ticks while it presses. Nothing is lost and it
  comes out when the hand lets go. On the shelf, a hand slammed onto the stacks squeezes them
  into each other the same way (a bolt and a nut 2.9 mm, 10 ticks). Heavier consumables, or a
  hand that presses softer on what is light, would fix it.
- **The tool shelf hangs over the right half of the bench, on the kit's layer** (layer 0, 3 cm
  above the kit): a hand reaches the kit there from the side, under the shelf, or from another
  layer, and a part dropped from above lands on the shelf. The tests that drop parts onto the
  bench kit or slam a hand onto it take the shelf away first (`without_the_shelf`).
- **Gears roll when dropped from high up.** From 5–10 cm a gear stays within 5 mm of where it
  lands and falls asleep; from 30 cm `gear_20` and `gear_32` still roll about 4 cm.
- **No part goes faster than 8 m/s** (`MAX_PART_SPEED`). A part falls 3.3 m at scale 1 before
  it gets there, so only throws and velocities set by a script or `physics.set_velocity` are
  slowed: a gear thrown at 20 m/s goes 8.
- **At scale 1 a wheel balanced on top of a gear stays awake.** Centred on a `gear_20` or
  `gear_32` it rocks on two teeth for ever (a little off centre it rolls off and sleeps); at the
  workshop's scale 10 every such stack sleeps (measured at contact frequencies 360 and 400). With
  one solver iteration the two teeth it stands on take the load in turns, a small rocking just
  above the sleep threshold (2 cm/s); softer contacts (240 Hz) let it sleep but put parts deeper
  into each other elsewhere.
- **A wheel driven into a side board wedges** between the board and what it stands on (the
  rover on marbles stalls there until its motors are reversed). That is traction, not parts
  inside each other.
- **Under load a motor turns slower than its speed.** The workshop solves its constraints with
  one solver iteration (four sweeps): a motor gets the speed it asks for against the bodies as
  the sweep leaves them, and the screws and axles solved after it still pull those bodies back
  into place, so part of every turn is lost. Measured on the crane above (`build.motor` at
  3 rad/s for 90 ticks, 4.5 rad): at scale 10 the hoisting drum turns 3.9 rad (with no rope,
  2.97 of 3.0 rad in 60 ticks); at scale 1 it turns 0.94 rad and the 40 g load comes up 2 mm.
  Eight sweeps: 2.7 rad, 19 mm; four solver iterations: 3.4 rad, 26 mm. The parked crane stays
  put in every case (0.01 mm in 300 ticks). More iterations change every golden
  (agent-friction.md #47).
- **`substeps` is at its maximum (8).** The physics of a tick costs about 0.5 ms on average
  (1.1 ms at most) for the rover scene's 120 bodies in a dev build.
- **Chain ropes stretch.** The `rope` part is a chain of revolute joints; under a load much
  heavier than its segments the solver does not converge (a few percent under its own weight,
  more under the hand's full 5 N). It returns to its length. Ropes made with `build.rope` do
  not stretch (a rope joint), but they do not wrap around what is in their way either: they
  bend only over the points they were laid over.
- **A rope runs over its points without friction**, and the drawing shows it straight from point
  to point. A rope over a point of a part that turns (a pulley wheel) does not turn it.
- **`turn` swings the part about the grip point**, not about the part's own centre.
- **Wheel notches less than 0.13 s apart are one hop**, and after a fast trackpad swipe the next
  hop has to wait until the coasting ends (about a second on macOS). `E` / `Q` hop at once,
  every press. The smallest wheel movement starts a gesture, so a finger resting on a touch
  mouse can hop one layer.
- **A tool acts where the item is**, and a carried item hangs under the hand: aim with the item,
  not the cursor.
- **A refused call is a no-op only after `build.*` calls.** A room check syncs components
  into the physics state first. After `build.*` calls nothing is pending, so a refused
  `build.spawn` / `build.snap` / `build.use` changes nothing (tested: the same hashes and
  poses with and without it). Bodies made or changed through the generic API (`entity.spawn`,
  `scene.spawn`, `entity.set`) stay pending until the next sync, and a build call in between,
  refused or not, syncs them early. When a later generic spawn reuses a lower entity index,
  the two bodies then enter the solver in the other order, and the run differs from one
  without the call for good (hashes at once, poses in the last digit after contacts; measured,
  they do not converge). Runs that make the same calls, refused ones included, are identical:
  do not drop refused calls from a replay, or make bodies through `build.*` only
  (agent-friction.md #37).
- **Gears mesh by their pins only.** The pin gives only for a gear seated by `snap`, and only
  beside gears on pins of the same host; a gear carried onto a pin by `hand.hop` beside a gear
  it would jam with is left unlocked without a note (snap it instead). Gears that are not on
  pins, or on pins of bodies that move against each other, are left to the physics.
- **What a tick can cost.** Every layer check walks all bodies. With 1000 parts on one layer, a
  refused seated snap (31 poses; a seat tries 95 at most) takes about 10 ms and a refused spawn
  beside a solid hand about 1.5 ms in the dev build; four actions a tick per hand bound it. A
  broad-phase query in gv_physics would make both cheap.
- **Parts forced into each other are slow.** A pair of gears inside each other costs 1.5 to
  3 ms a tick in the dev build. `force` goes into 8 bodies at most, so a script that loops on
  one spot stops at nine parts. One that sets out to can still fill the workshop with such
  piles: 990 small gears each inside eight others take 12 s for the first tick (less as they
  come apart: 1.4 s a tick over the next second), 114 piles of nine large gears 15 s a tick,
  both without a panic (measured; before the limit 997 gears on one spot took 76 s and ended
  in a solver panic). The generic `entity.spawn` and `scene.spawn` have no room check at all
  (physics.md, Known limits).
- **Remove pins and hands through `build.delete` / `hand.leave`.** The generic `entity.despawn`
  on a pin leaves its lock joint behind (the part stays pinned to the host by an unmarked
  `physics.Joint`); on a hand it leaves the grip joint's entity.
- `sandbox.player` (the showcase's character) still reads the device `input.State` directly; it
  has no entity in the workshop, but it must move to `input.Players` before the showcase is
  played over a network.
- A part cannot span two layers (one collider per body); build it from two bodies and a screw.
- **A connector breaks only when it was given limits** (`joint.make {strength}`,
  `joint.set`, `build.fix {strength}`, the editor's strength): nothing the anchor and motor
  items, `build.*` or the editor make has a `joint.Stress` unless it is given a strength, so it
  holds whatever it carries, as before; what the torch and the screwdriver make has one (a
  weld of strength 10, a screw of 16, a bolt of 40: tool.md). A weld with a `yield_torque`
  bends before it breaks, and a weld made with `strength` has one (joint.md, "Bending").
  **Slides and springs are made by `joint.make` and the editor's Slide and Spring modes**
  (editor.md); no hand action makes them (a bolt: also the screwdriver with a bolt and a nut,
  tool.md, and the Bolt mode). A slide's or a spring's numbers cannot be changed after making:
  delete it and make it again.
- **`joint.make {kind: "screw"}` joins adjacent layers; `build.fix` screws through several**
  (the layers between): the one difference between the short form and the maker, kept so that
  nothing built by pointing changed.
- **A part kind is one body** (the rope, made in code, is the exception). A kind file with
  several bodies is a machine kind ([machine.md](machine.md#machine-kinds)): it spawns whole,
  each body a part, but it holds to nothing (no pins or points of the board, no bench) and its
  bodies must be bound together.
- **What a kind does is still code, by name**: a new kind file gives a new part, an item only
  of what the code knows by name (anchor, motor), not a new gear tooth count that meshes or a
  new drum (The catalog is data, "What stays in code"). A new tool is data: a kind file with a
  `tool.Tool` and a row of `tables/tools.json` ([tool.md](tool.md)).
- **A new kind file in a running game needs `assets.reload {}`** (a rescan of the packages);
  edits of a file that is already a kind are picked up by hot reload or `assets.reload {path}`.
  The parts panel reads the catalog once and after its own actions, so it shows a changed
  catalog after the next click in it.
- **Parts outlive their kind.** A part whose kind left the catalog (a mod disabled) stays a
  part with its `build.Part.kind`; it is no item any more, and `editor.duplicate` of it
  says `unknown kind`.
- Seating applies to a single part sent alone whose free sockets are over one pin (the nearest
  socket is seated). A part over two pins is not seated: it locks on both when the second pin
  is within 2 mm of its hole (the pin gives), and the locks pull it onto them over the next
  ticks, clear of what is beside it only as far as the physics keeps it.
- A lock reaches 6 mm, so a hole cannot be put closer than that beside a free pin of its layer
  without locking onto it.
- Hands do not grab fixed bodies, and a pin grab needs a host that can move.
