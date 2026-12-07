# Workshop: depth layers, ghost hands, building tools (apps/gravivarg)

## Purpose

The game layer that multiplayer is built around: players build machines together on a board made
of **depth layers**, each with a **ghost hand**, out of parts and connection tools.

- `apps/gravivarg/src/build.rs` (`build` plugin): parts, anchor pins, fasteners, tool items,
  layer shifts.
- `apps/gravivarg/src/hand.rs` (`hand` plugin): one hand per player.
- `packages/core/scenes/workshop.scene.json`: the scene the game boots (bench, pegboard, a
  starter kit).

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

## Layers

- Layers are `physics.DepthLayer` indices `0..=7` (`MIN_LAYER`, `MAX_LAYER`). Layer 0 is nearest
  the board; layer `i` is drawn at z = `i × 8 mm` (`LAYER_SPACING`).
- Parts and hands touch only what is on their own layer. Bodies without a depth layer (bench,
  side boards, ceiling) are on every layer.
- Bodies on different layers act on each other only through a joint: a **screw**, an **anchor
  pin** lock, a hand's grip, or a **weld** (same layer).
- A layer change is instant and checked (`build::shift`): every body of the group must fit where
  it goes, else it is refused and names what is in the way (`blocked_by`). A lock or a grip does
  not make room: a part never lands on the body it was pinned to, nor on a hand that holds it
  and stays (both would be left inside each other once the lock or grip ends).
- The workshop is the square |x|, |y| ≤ 10 m (`BOUNDS`): cursors are kept inside it, nothing is
  spawned outside it, and a part that leaves it is removed with what hung on it (tick 180).
- A workshop holds at most 1024 parts (`MAX_PARTS`; a rope is 12): `build.spawn`, a hand's
  `spawn` and scene kits are refused beyond it.

## Components

| Name | On | Fields |
|---|---|---|
| `build.Part` | a carried thing (gear, rod, wheel, rope segment, tool item) | `kind` (catalog), `sockets`: part-local points that lock onto a pin |
| `build.Anchor` | a pin entity | `host` (body it is fixed to; none = the world, the pin is then a fixed body), `local` (pin position in the host's frame), `layer` (the layer it sticks into: host layer + 1), `motor` `{on, speed, max_torque}`, `lock` `{part, joint, socket}` |
| `build.Fastener` | a `physics.Joint` entity | `kind`: `screw` (adjacent layers), `weld` (one layer), `link` (rope segments) |
| `build.Kit` | a scene placeholder | `kind`, `layer`: replaced by the catalog part at its `core.Transform2D` on the first tick |
| `hand.Hand` | a player's hand | `player`, `layer`, `solid`, `blocked`, `angle`, `grip` `{target, joint, pin, mass, inertia}`, `note` |

### Catalog (`build.catalog`)

| Kind | What | Sockets |
|---|---|---|
| `gear_12`, `gear_20`, `gear_32` | spur gears, module 2 mm (pitch radius = teeth mm) | the bore |
| `rod_5`, `rod_7`, `rod_11` | perforated rods, holes at 10 mm pitch | every hole |
| `crank` | crank arm, 40 mm throw | pivot and crank pin |
| `wheel` | rubber wheel, radius 20 mm, 30 g | the hub |
| `rope` | 12 linked capsule segments, 96 mm, 8 g each | the two ends |
| `screw` | tool item: fixes two bodies on adjacent layers together | |
| `anchor` | tool item: leaves a pin on a body or on the bare board | |
| `motor` | tool item: an anchor whose pin drives the locked part (3 rad/s, 0.2 N·m) | |
| `welder` | tool item (not used up): welds two bodies of its own layer | |

Gears, rods and the crank are the cooked SolidCraft parts (`core:/prefabs/parts/*`); a test checks
the catalog's sockets against the cooked `*.part.json`.

## Pins, locks and seating

- **Using an anchor or motor item** (`build.use`, a hand's `use`) leaves a pin where the item
  is. With a body under it on the layer behind (`layer - 1`), the pin is hosted by that body and
  moves with it; over the bare board it is fixed to the world. Two pins cannot share a spot.
- **Lock.** When a part arrives on a pin's layer with a free socket within 3 mm
  (`LOCK_TOLERANCE`) of a free pin, a revolute joint locks it on (a motor pin drives it). A part
  that leaves the pin's layer comes off. Deleting a pin frees its part.
- **Seating.** A single part sent alone onto a pin (`hand.snap`, `build.snap`) is put with its
  socket exactly on the pin. If it does not fit like that, it is turned about the pin, one
  degree at a time up to ±15° (`SEAT_STEPS`), until it does: a gear's teeth find the gaps of the
  gear it will mesh with. If no turn fits, the snap is refused and the part stays as it was.
  A part carried along by `hand.hop` is not seated; it locks where it is and the joint pulls it in.
- **Motor pins.** `build.motor {anchor, on?, speed?, max_torque?}` reads or sets the drive; a
  hand's `use` over a motor pin cycles on → reversed → off.
- **The top layer.** The pin of a host on layer 7 sticks out of the workshop (layer 8): nothing
  can be put on it and no hand reaches it until the host comes back down.
- **Groups.** Bodies joined by screws, welds or rope links form one group; a layer change moves
  the whole group or nothing. A group fastened to a fixed body does not move.

## Tools

- **Screw** (used up): held one layer in front of two stacked bodies (layers `k-1` and `k-2`, or
  behind them: `k+1`, `k+2`), it fixes them together where it is. The body must be under the
  screw's centre within the pin radius (3.5 mm): the middle of a rod hole does not count.
- **Welder** (stays): joins the two nearest bodies that can move within 12 mm on its own layer.
  With only one such body within reach, it welds that one to the nearest fixed body within
  reach (the bench): to weld a part to the bench, keep other loose parts 12 mm away.
- **Anchor / motor** (used up): see above.
- `build.delete` / a hand's `delete` removes a part (a whole rope for one of its segments), a
  pin, a screw or a weld; connectors of a removed body go with it.

## The hand

- A hand appears when its player first sends input and is removed when the player leaves
  (`hand.leave`, `input.player {leave: true}`). Players are stepped in id order.
- **Ghost**: it sits on the cursor and touches nothing. `hop` changes its layer.
- **Solid** while `materialize` is held, unless the cursor is inside a collider of the hand's
  layer (`blocked`, the ghost turns red; it appears as soon as the spot is free). A solid hand is
  a dynamic body (0.3 kg, radius 6 mm, no gravity) pulled toward the cursor by an implicit,
  critically damped spring (`FOLLOW_RATE` 40 rad/s) limited to 15 N. It pushes parts of its
  layer, is stopped by walls, and what it lets go keeps its velocity (a throw).
- **Grab** (held): on the press, a solid hand grips the nearest dynamic body it touches (within
  4 mm) with a fixed joint, and a wrist spring (limited to 0.08 N·m) holds the grip angle. If it
  touches nothing, it takes the nearest free **anchor pin of its own layer** within 12 mm whose
  host can move: the hand jumps onto the pin and holds the host, a body of the layer behind, by
  a revolute joint. That is how a hand drags a part of the adjacent layer.
- **Actions** (one tick each): `hop ±1` (the hand goes one layer with everything it holds, if it
  all fits), `snap ±1` (what it holds goes to the adjacent layer alone and the hand lets go),
  `turn n` (the grip angle turns n × 15°, a quarter turn at most per action), `use` (apply the
  held tool item, else switch the motor pin under the hand), `spawn` (a catalog kind at a ghost
  hand, or beside a solid one), `delete` (the held part, else the connector under the hand).
  A hand takes four actions a tick (`MAX_ACTIONS_PER_TICK`); more are dropped and its note says
  so.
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
  is clamped to `0..=7` and a solid hand's body follows it. Tool items on a layer outside
  `0..=7` are refused.

### Devices (the local player)

| Input | Does |
|---|---|
| mouse | cursor: the point under the mouse on the plane of the hand's layer |
| right button (held) | materialize |
| left button (held) | grab |
| wheel, `E` / `Q` | hop +1 / −1 |
| `X` / `Z` | snap +1 / −1 |
| `T` / `R` | turn +15° / −15° |
| `F` | use |
| `Delete`, `Backspace` | delete |
| `1 2 3` gears 12/20/32, `4 5 6` rods 5/7/11, `7` crank, `8` wheel, `9` rope, `0` screw, `B` anchor, `M` motor, `N` welder | spawn |

The binder (`hand::device_binder`) turns device state into `PlayerChange`s for the local player
and emits only on device activity, so an idle device leaves the player to `input.player`.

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
| `hand.spawn` | `kind` | |
| `hand.state` | `player?` | every hand: layer, pos, solid, blocked, grip, note, cursor, held |

`build.*` methods act at once (for agents, scripts and tests; players go through the hand):

| Method | Params | |
|---|---|---|
| `build.catalog` | | kinds with `sockets` and the room they need (`radius`, `bar`, `rope`); `max_parts`, `bounds` |
| `build.spawn` | `kind`, `pos`, `layer` 0, `rot` 0, `name?`, `force` false | refuses when something is in the way (`blocked_by`), outside the workshop, or when it is full |
| `build.use` | `item` | apply a tool item where it is → `{made, entity, bodies, consumed}` |
| `build.snap` | `entity`, `delta: ±1` | move a body and its group one layer (seats and locks) → `{moved, locked, released}`; not a hand (`hand.hop`) |
| `build.motor` | `anchor`, `on?`, `speed?`, `max_torque?` | sets what is given and returns the pin; with no field it only reads (`build.state` lists motors too) |
| `build.delete` | `entity` | part, pin or fastener |
| `build.state` | | parts, anchors (lock, motor), fasteners, layer range |

## Systems

| Order | System | |
|---|---|---|
| 180 | `build.prepare` | kits → parts; remove parts that left the workshop; drop connectors whose bodies are gone, keep hosted pins one layer in front of their host, free locks whose part left |
| 200 | `hand.update` | one hand per player, stepped from that player's input in id order; then grips that no longer hold are ended |
| 490–510 | physics | |
| 520 | `build.follow` | pins and fastener marks follow their bodies; visuals at their layer's depth |

## Determinism

- A hand reads nothing but its player's `PlayerInput` (cursor, held controls, actions) and the
  world. Device input, `hand.*` calls and recorded frames all arrive as the same per-player
  changes, so `input.record` → `input.replay` reproduces the state hash (test).
- Angles use `libm` sin/cos (the platform's differ between native and wasm); queries return hits
  in entity order.
- **Native == wasm**: the workshop tests run natively and as wasm under node
  (`cargo wtest -p gravivarg`, part of `cargo xtask check`), and three golden hashes must match
  on both: a gear train built with the hand (`fa41955d1be854a9`), a two-player session
  (`e9e525476f81ca35`) and the workshop scene with a carried wheel (`b4fe16e4ac0ad036`). Over
  MCP, `tools/agent/engine_e2e.py` runs a two-player session (two hands hold a gear each, mount
  them on a motor pin and an anchor pin, the train turns at the 12:20 ratio) on native nogpu,
  native headless and the wasm build under node, and requires equal state hashes. In Chrome (windowed web, WebGL2) the same calls give a world identical to native
  nogpu, entity by entity; the full state hash differs only by the device resource
  `input.State` (the canvas size and the mouse position derived from it), see Known limits.

## Tests

- `apps/gravivarg/tests/workshop.rs` (native and wasm, through the API only): a ghost hand per player;
  refusing to materialize inside an object; inertia, pushing, walls; grab, carry, pull, throw;
  two players carry one rod; collision only within a layer; hop with a held part, snap alone;
  locking on an anchor and coming off; seating of a snapped gear (regression); grabbing a part
  of the adjacent layer by its anchor; screw; welder; rope; wheel and motor; delete; a motor
  driving a gear train built only with the hand; record/replay hash; hands and grips in
  snapshots; the three `golden_*` hashes; the workshop scene's starter kit; catalog sockets
  against the cooked parts; regressions: a held part never stalls the hand, layers written far
  out of range never overflow, the grip angle stays within one turn, a pinned part and its host
  never land on each other, a grip ends when its part or pin leaves the hand's layer, a part
  never lands on a hand that holds it (also with a grip taken in the same tick), `hand.turn`
  takes a quarter turn at most and never panics, `build.snap` refuses a hand, the workshop's
  edge and part limit, a motor at speed 0 switches off, four actions a tick.
- `tools/agent/engine_e2e.py` (`cargo xtask test mcp`): the session above over MCP.

## Known limits

- **The state hash includes the device.** `input.State` (keys, mouse, viewport size) is hashed
  simulation state. Two machines with different window sizes have equal worlds and different
  hashes. Netcode has to compare (and synchronize) the state without the local device resource.
- **A hand is a CCD bullet only while it holds nothing.** rapier's CCD sweep ignores joints with
  `contacts_enabled: false` and takes the other body at its end-of-step pose, so a bullet hand
  was stopped by the part it carried (physics.md, Known limits). A hand that holds a part can
  therefore tunnel through a thin part of its layer at high speed; fixed walls stop it either way.
- **Ropes stretch.** A rope is a chain of revolute joints; under a load much heavier than its
  segments the solver does not converge in 8 iterations (about 3 % under its own weight, up to
  twice its length under the hand's full 15 N). It returns to its length. An end-to-end length
  limit needs a rope joint in gv_physics.
- **`turn` swings the part about the grip point**, not about the part's own centre.
- **A tool acts where the item is**, and a carried item hangs under the hand: aim with the item,
  not the cursor.
- **A refused call can move the hash until the next tick.** Layer checks sync components into
  the physics state first. A refused `build.snap` / `build.spawn` changes no component, but when
  component changes were pending (parts spawned or moved since the last tick) the state hash
  differs right after it; after the next tick it is the same as without the call (checked over
  MCP). Compare hashes at tick boundaries.
- **What a tick can cost.** Every layer check walks all bodies. With 1000 parts on one layer, a
  refused seated snap (31 poses) takes about 10 ms and a refused spawn beside a solid hand about
  1.5 ms in the dev build; four actions a tick per hand bound it. A broad-phase query in
  gv_physics would make both cheap.
- **Remove pins and hands through `build.delete` / `hand.leave`.** The generic `entity.despawn`
  on a pin leaves its lock joint behind (the part stays pinned to the host by an unmarked
  `physics.Joint`); on a hand it leaves the grip joint's entity.
- `sandbox.player` (the showcase's character) still reads the device `input.State` directly; it
  has no entity in the workshop, but it must move to `input.Players` before the showcase is
  played over a network.
- A part cannot span two layers (one collider per body); build it from two bodies and a screw.
- Seating applies to a single part sent alone with exactly one free socket over a pin.
- Hands do not grab fixed bodies, and a pin grab needs a host that can move.
