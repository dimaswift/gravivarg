# Dock: sockets and the plugs that dock into them (apps/gravivarg)

## Purpose

A **socket** is a point on a part's edge that takes **plugs** of its tag; a plug brought
within reach docks, held by a connector that a pull harder than the socket's strength breaks.
It is how a wire is plugged into a battery, a lamp into a holder, a tool into a charger:
data, not code. Designed in [ADR 0009](../adr/0009-core-entities.md) §7; power
([power.md](power.md)) is built on it. A socket with a `power.Port` is a
device's socket: a wire's plug docked in it joins the port's node to the wire's other end;
`power.wire` makes a wire of two plugs and a rope and asks both plugs in; a plug pulled out of a
port while its wire carried current sparks (`power_spark`).

- `apps/gravivarg/src/dock.rs`: the `dock` plugin: `dock.Socket`, `dock.Plug`, the systems
  `dock.update` (Tick 205) and `dock.out` (Tick 531), the socket drawing (from `build::follow`).
- `apps/gravivarg/src/dock/api.rs`: the API group `dock` (5 methods).
- `apps/gravivarg/src/results.rs`: what the methods answer (`Dock*`).
- `packages/core/tables/effects.json`: the effects `dock` (seated: a clink) and `break_dock`
  (pulled out: a thud and sparks).
- `build::FastenerKind::Dock`: the connector (a fixed joint, host to plug), and `connected_set`'s
  rules: a dock binds nothing (`bound`: no machine is made of a plug and its socket), and is
  followed by `Rule::Tied` and `Rule::Fastened` (a machine moved carries what is docked in it).

No Rust names a device: a battery's socket, a lamp's plug and a wire's two plugs are kind files
with these components (principle 1).

**Worked examples: the devices of the core package** ([power.md](power.md), "The devices, as
files"). Every power socket is a `dock.Socket` that `accepts: "power"`, with a `power.Port`
naming its device's node, at its body's edge, facing out:

| Kind file | Socket(s) | Plugs |
|---|---|---|
| `packages/core/prefabs/kinds/battery.prefab.json` | `terminal` on top (`local [0, 0.019]`, `dir [0, 1]`) | |
| `electric_motor.prefab.json` | `socket` at the housing's left end (`dir [-1, 0]`) | |
| `button.prefab.json` | `in` left (node: the housing), `out` right (node: the cap) | |
| `lamp.prefab.json` | `base` at the left of its brass base | |
| `wire.prefab.json` | | `plug_a`, `plug_b` (tag `power`), a rope cable between them |

A docked plug's +x points into its socket: carried by a hand, a plug goes into a socket that
faces up (the battery's terminal) turned a quarter (`hand.turn` 6 steps of 15°), into one that
faces left (the motor's, the lamp's, the button's `in`) as it lies, into one that faces right
(the button's `out`) turned round. The wire is one kind of three tied entities (power.md says
why); a wire with both plugs in one machine's sockets rides with it (machine.md, "Riders").

## Components

| Component | On | Fields |
|---|---|---|
| `dock.Socket` | an entity of its own (no body), of the host's machine, drawn | `host` (a part: a body with `build.Part`), `local` ([x, y] in the host's frame, within 1 m of its origin; default [0, 0]), `dir` (the way out, any length but zero; default [1, 0]), `accepts` (a tag: 1..=32 bytes of a-z, 0-9, `_`, `-`, `.`), `reach` (m, 1e-4..=0.05, default 0.004), `strength` (N, 1e-4..=1e4, default 2), `on` (default true); state: `plug`, `joint` |
| `dock.Plug` | a small body | `tag` (as `accepts`), `armed` (default true); state: `socket` (docked in), `to` (asked in by `dock.plug`), `from` (the socket it last came out of) |

- **The socket's point** is where a docked plug's origin is held; docked, the plug's +x axis
  points into the socket (against `dir`). A kind file puts the point where the plug's body
  stands on the edge, not inside it (the test socket block: 3 mm above its top edge for a 6 mm
  plug), so a plug pulled out does not push against its host.
- **The socket entity's pose** is its host's point, turned to `dir` (`build::follow`, Tick 520
  and every method that moves parts, writes only what differs). It is drawn there: its own
  `render.Visual` when its entity has one (a kind file's), else a small steel slot 4 × 7 mm
  whose outer end is at the point (so it sits in the edge when the point is on the edge);
  tinted green while a plug is in it. A kind whose point is off the edge gives its socket a
  look of its own with an `offset`: the test socket block draws its slot 5 mm back from its
  point, in the block's edge.
- **Looked at** (headless, the workshop scene, a camera 11 cm from the board): two socket
  blocks, a plug docked in one and one lying beside the other. The slots are set into the top
  edges, the taken one green, the free one grey; the docked plug stands upright on its slot,
  brass, centred on it. Docking shows one small white glint on the plug at the socket's point
  for a few frames; an unplugged plug stays where it stood (nothing is thrown), the slot turns
  grey and two or three pale specks rise from the point. The effects play at the socket's
  point, which a kind file puts where the plug's origin is held.
- **A socket belongs to its host's machine** (`machine::machine_of`): `machine.info` on a socket
  names its host's machine; `machine.copy`, `move`, `delete` and `save` take it along.

## Docking: `dock.update` (Tick 205)

After the hand (200) moved what it holds, before the watches (207) and the power solver (210)
read who is plugged in. To a fixed point (four passes at most): what a pass frees, the next may
dock.

1. **The sockets, in entity order.** A hostile socket (its host gone, no part, a connector, or
   the socket on a body) is removed with one warning, its plug undocked (`deleted`). A docked
   pair whose plug is gone is undocked (`deleted`); whose pairing or connector does not hold
   (data: the plug names another socket, the connector went) is undocked (`broken`); whose
   socket is off is undocked (`off`, with the effect `break_dock`). A docked pair's connector
   keeps a `joint.Stress` of the socket's strength (given back with a warning if data took it).
2. **The plugs, in entity order.** A `dock.Plug` on what is no body (or on a connector) is
   removed with a warning. A plug whose socket does not hold it is out (`broken`, or `deleted`
   when its socket is gone). A plug asked in by `dock.plug` docks there, or the reason is
   logged (`log.tail {target: "dock"}`). A plug that came out (`from`) docks nowhere until its
   origin is farther from that socket's point than the socket's reach: **no immediate redock**.
3. **Free armed plugs dock.** Every pair of a free armed plug and a free socket that is on,
   accepts its tag, is on its layer, and whose point is within the socket's `reach` of the
   plug's origin; sorted by distance, then plug, then socket (entity order); taken greedily.
   So **the nearest wins**, a tie goes to the lower plug, then the lower socket, and **two plugs
   racing for one socket** in the same tick: the nearer docks, the other stays free (it docks
   elsewhere in that pass if another socket is in reach).
4. **The dock**: a `build.Fastener` of kind `dock` holding host and plug by a fixed joint (no
   contacts between them), with a `joint.Stress` of `strength` newtons (and `strength` × 6 mm of
   torque), made **as they are** (zero error: the solver corrects nothing at once). `docked
   {socket, plug, joint}` goes to the host and the plug; the effect `dock` plays at the point.
   It counts against the workshop's connectors.
5. **Seating** (once a tick, to every docked pair): the joint's anchor on the plug moves toward
   the plug's origin by `SEAT_STEP` (0.5 mm) and its angle toward the seat by `SEAT_TURN`
   (0.1 rad). The solver draws the plug along, at 3 cm/s at most: a plug at the edge of the
   default reach is home in 8 ticks. **Measured**: 3.5 mm off, home in 7 ticks, the longest step
   0.5 mm, nothing tied to it thrown. `dock.info` says `seated`.

## Coming out: `dock.out` (Tick 531)

Right after `joint.stress` (530) broke what was pulled too hard, before `machine.track` (532).
A pair whose connector went in this tick is undocked: `undocked {socket, plug, why}` to the
host and the plug, why:

| why | When |
|---|---|
| `pulled` | the dock's `joint.Stress` broke it (`joint_broke` with why `force` or `torque`): a pull harder than the strength, by the stress rules ([joint.md](joint.md): ratio counts, `hold` ticks, quiet ticks) |
| `asked` | `dock.unplug`, or `joint.break` on the connector |
| `broken` | anything else took the connector (data) |
| `off` | the socket was turned off (`dock.update`) |
| `deleted` | the plug or the socket's host went (`dock.update`) |

The connector's break plays `break_dock` (the stress break effect, source "break"); `off` plays
it too (from the socket). The plug remembers the socket it came out of (`from`).

**A hand pulls a plug out at the socket's strength** (the hand pulls with `hand::MAX_FORCE`,
5 N): sockets of 2 N and 4 N let go within the stress rule's hold, 100 N holds (the dock reads
the hand's 5 N). The dock reads more than 5 N for a few ticks as the hand's body, which gathered
speed before the plug held it back, is stopped: measured 5.74 N on a socket of 2 N and 6.76 N on
one of 4 N (the test bounds it by 1.5 × 5 N).

## API

| Method | Flags | What |
|---|---|---|
| `dock.info {entity}` | | a socket, a plug or a dock connector: the socket row, the plug row, and for a free plug the nearest socket (its tag's, else any) with its distance and why it does not dock |
| `dock.list {docked?, limit?}` | | the sockets and plugs by entity (`docked: true` the pairs only, false the free ones), the counts |
| `dock.plug {plug, socket}` | mutates | the plug (within 5 cm, not held by a hand, fastened to nothing) put at its seat at rest; the next tick docks it (`docked`, the effect) or logs why not |
| `dock.unplug {plug \| socket}` | mutates | the pair's connector asked to break (as `joint.break` asks): the next tick breaks it, `undocked` why `asked`; a plug only asked in is no longer asked |
| `dock.set {entity, on?, armed?, strength?}` | mutates | a socket's `on` (off lets its plug go in the next tick) and `strength` (the connector's Stress follows at once and its bodies wake: the next tick's load is judged), a plug's `armed` |

The inspector shows `dock.info` for a selected plug (the socket and device it is docked in) and
for the sockets of a selected part (the plug each holds, and a gauge of its pull against the
socket's `strength`: editor.md, "Read-outs").

Refusals name what to do: a plug too far (`bring it within 50 mm`), on another layer, in another
socket (`dock.unplug` first), a taken or off socket, a wrong tag, a plug held by a hand (let go)
or fastened to other bodies (`machine.move` what it is on). Any entity given to any method is
answered or refused; none panics (tested over every entity of a world).

## Signals

| Signal | To | Data |
|---|---|---|
| `docked` | the host and the plug | `{socket, plug, joint}` |
| `undocked` | the host and the plug | `{socket, plug, why}`: `pulled`, `asked`, `broken`, `off`, `deleted` |
| `joint_broke` | the host and the plug | the connector's break, `kind: "dock"` ([joint.md](joint.md)) |

The machine relay brings them to the scripts of the host's machine (and of the plug's).

## Machines

- **`machine.copy`** copies a machine's sockets (each its host's) free: no dock is copied, and
  no request or memory of one (`dock::reset_copied`); a dock to a plug outside the machine is
  `left`. The tick docks what is in reach.
- **`machine.move`** carries the plugs docked into it from outside (as a rope's load):
  `connected_set` with `Rule::Tied` when docks leave the machine, or when it has riders.
- **Riders**: plugs docked in its sockets, bound to nothing, on a rope that ties
  only it and such plugs (a wire with both ends in it) are copied and saved with the machine, cable and
  all; their docks are not `left`. The copy's plugs are free at their seats and dock in the
  next tick (machine.md, "Riders").
- **`machine.save`** writes its sockets free (`plug`, `joint` null); a docked plug from outside is
  not of it. **Machine kinds** may carry sockets: each must name a body of the file as host and
  be free, else the kind is left out with the reason (`build.catalog` `skipped`).
- **`machine.delete`** takes the sockets with their hosts; their plugs are out (`deleted`) in the
  next tick. `machine.shift` moves a machine's layers: a docked pair across layers stays docked
  (the layer is checked when docking only).

## Hostile input

`entity.set` / `entity.patch` of `dock.Socket` or `dock.Plug` is checked by the components'
invariants (finite `local` within 1 m, a direction, a tag, reach and strength in range): what
fails is refused with the field. What passes but makes no sense is repaired by the next tick with
one warning (`log.tail {target: "dock"}`): a socket on a body or on a host that is no part is
removed; a pair rewritten by data (a socket naming a plug that names another socket, a
connector that is no dock) is undocked as `broken`; a dock connector no docked socket names
is removed; a `dock.Plug` on what is no body is removed. A plug broken out by data does not
dock again at once.

## State and determinism

Everything a dock is lives in the two components and the dock connector (a `build.Fastener`
with `physics.Joint` and `joint.Stress`): in every snapshot, the same natively and in wasm,
with frames or without, after a restore at any tick and through `project.save` / `project.open`
(`tests/dock_state.rs`: a session that docks, unplugs, plugs again, turns off, pulls out by
weight and deletes gives the same hashes and signals after a restore at every tick). Order is
entity order everywhere; distances are compared as f32 with ties by entity.

What the systems keep between ticks (runtime, never state): the versions of the columns each
read and the poses it depends on. `physics.writeback` writes `core.Transform2D` in every tick,
at rest too, so the update keeps the poses of the few bodies it watches (plugs that came out
and their sockets' hosts; free armed plugs and the hosts of free sockets while both exist), and
the drawing the poses of sockets and hosts. A restore touches every version: the first tick
after it runs every pass once.

`joint.Stress` is one of the columns the update reads (the sockets pass keeps each dock
connector's limits at its socket's strength), and it is written in every tick any loaded joint
with a Stress moves: a running machine anywhere, docks or none. When it is the only column
that moved and the watched poses are the same, the update checks only that every docked pair's
connector still has its socket's limits and skips (without that check it would run every
pass in every tick a machine ran elsewhere: 0.4 ms in the test profile, above the bound
below).

## Cost

By the per-system clock, the test profile (gravivarg at opt-level 0), lowest of three runs of
60 frames (`what_docks_and_watches_cost_a_tick`; native, December 2026):

| World | `dock.update` | `dock.out` | `build.follow` (with the drawing) |
|---|---|---|---|
| no socket (100 blocks) | 0.0002 ms | 0.0001 ms | 0.027 ms |
| 100 docked pairs, 100 free sockets, 100 free plugs, asleep | 0.026 ms | 0.0004 ms | 0.16 ms |
| the same, 50 unplugged and 50 plugged every tick | 1.14 ms | 0.29 ms | 0.29 ms |

At rest nothing is written (`docks_and_watches_at_rest_write_nothing`: 600 ticks write no dock,
fastener, joint, stress or visual column). The bounds the test asserts are about ten times
these, natively and in wasm.

## Tests

- `tests/dock.rs`: docking and seating gently; what keeps a plug out, as `dock.info` says; the
  nearest wins, ties and races; no immediate redock; a hand pulls a plug out at 2 and 4 N, not
  at 100 N, with the effect; off; deleting either side; a sleeping plug falls out when its
  socket's strength drops below its weight; refusals; hostile data; every method given any
  entity.
- `tests/dock_state.rs`: principle 5 for every `dock.*` and `sense.*` method that writes; the
  session restored at every tick and through a project; machines with sockets copied, moved,
  saved, spawned and deleted; machine kinds with sockets; at rest writes nothing; cost.
- `tests/api_results.rs`: every method's reply fits its declared result.
- `tests/devices.rs`: the core package's devices plugged by the hand; a cart's wire copied,
  saved and moved with it.

## Known limits

- A dock is a fixed joint: a plug does not slide in along a rail; it is drawn home over a few
  ticks. A plug can dock against a socket from any side within reach (the angle is fixed by
  the seating, not checked when docking).
- `body.copy` copies a body, not its sockets (they are entities of their own); `machine.copy`
  does.
- A plug docked into a socket of another layer by `machine.shift` stays docked.
- The hand's pull reads above its 5 N for a few ticks (its body's momentum), so a socket a
  little stronger than 5 N can still be pulled out by a jerk.
- `dock.info` says why a free plug does not dock, but not what pushed a docked plug out of its
  socket (a body over the seat, a pull): `undocked`'s `why` is `pulled` for both. `power.wire`
  refuses a seat another body covers (`blocked_by`); a plug docked by hand or by `dock.plug`
  over such a body is pushed out in its first tick ([agent-friction.md](../agent-friction.md)
  166).
