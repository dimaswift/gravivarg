# Sense: watches (apps/gravivarg)

## Purpose

A **watch** reads one value of an entity in every tick and, when a comparison has come out the
other way for long enough, flips: it sends its entity a named signal and can write the result
into a boolean of the entity. A button (a cap pushed in on its slide), a pressure plate, a fuse
(a joint's force) and a battery-low lamp are watches, not code. This is stage 6 of
[ADR 0009](../adr/0009-core-entities.md) (§7), part A.

**With power** ([power.md](power.md), part B): a watch whose `sets` is `power.Switch /closed`
on a switch's entity makes the switch the watch's: a button (a watch on its slide's position:
`pressed` / `released`, wired or not), a fuse (a watch on the switch's own `/current`: over
its limit it opens, `blown`). A hand's `use` leaves such a switch alone; `power.set` writes it
and says the watch will write it again when it next flips. The watch runs before the solve
(207 < 210): it reads the current of the tick before.

**Worked example: the button** (`packages/core/prefabs/kinds/button.prefab.json`, stage 6 C).
Its `slide` (a prismatic joint between housing and cap, limits −4..0 mm, a spring towards
+2 mm) carries `power.Switch {a: "@housing", b: "@cap"}` and

```json
"sense.Watch": {"source": {"joint": "position"}, "op": "<", "value": -0.0015, "hold": 2,
                "signal": ["pressed", "released"],
                "sets": {"component": "power.Switch", "pointer": "/closed"}}
```

so the cap pushed 1.5 mm in for 2 ticks closes the switch between its two sockets and says
`pressed`; let up, `released`. A hand pushing it, a marble dropped on it, a lever resting on it:
anything that pushes the cap (`tests/devices.rs`: the hand closes it in 5 ticks, a dropped
marble in 17).

- `apps/gravivarg/src/sense.rs`: the `sense` plugin: `sense.Watch`, the system `sense.update`
  (Tick 207) and the API group `sense` (4 methods).
- `apps/gravivarg/src/results.rs`: what the methods answer (`SenseWatch`, `SenseWatched`,
  `SenseList`).

## The component

`sense.Watch`, on the entity it watches and signals (a body, a joint, a pin, a socket...):

| Field | What |
|---|---|
| `source` | `{component, pointer}`: a number of a component of the entity (a boolean reads 1 or 0), an RFC 6901 pointer, e.g. `{"component": "core.Transform2D", "pointer": "/pos/1"}`; or `{joint: position \| speed \| force \| torque}`: a quantity of the joint the entity is (a `physics.Joint`, or a pin: the joint that holds its part) |
| `op`, `value` | the comparison: `>`, `>=`, `<`, `<=`, `==`, `!=` against a finite number in the reading's unit |
| `hold` | the ticks in a row the comparison must come out the other way before the watch flips, 1..=3600 (default 1) |
| `signal` | `[when it becomes true, when it becomes false]`, default `["rise", "fall"]`; `""` sends none; a name is a lower-case letter, then lower-case letters, digits and `_` (64 bytes) |
| `sets` | a boolean field of the entity (`{component, pointer}`) it writes `on` into when it flips, e.g. `render.Visual /visible`; null: none |
| `on`, `count` | state: the comparison as the watch has it, and the ticks in a row it has come out the other way (0..hold) |

**The joint quantities**:
- `position`: a slide: how far its second body is along the axis from the rail's origin, m; a
  hinge (a pin): the angle of its second body against its first, rad (-pi..pi); any other
  joint: the distance between its anchors, m (a spring's length).
- `speed`: how fast the position changes, m/s or rad/s (from the bodies' velocities).
- `force`, `torque`: what the joint carried in the last tick the solver worked on it, N and
  N·m: `joint.Stress.load` when the entity has a Stress (its share in a group of welds, as
  the stress rules judge it), else the physics joint's load.

## The system: `sense.update` (Tick 207)

After the docks (205: a watch on a socket reads it after this tick's docking), before the
power solver (210). In entity order, every watch reads its source:
- a value: the comparison; the same as `on` sets `count` to 0, the other way counts one more,
  and at `hold` the watch **flips**: `on` becomes the comparison, `count` 0, `sets` is
  written, and the entity is sent `signal[0]` (now true) or `signal[1]` (now false) with
  `{value, on, op, than}`;
- nothing to read now (the entity lost the component, a null, a pin without a part, a joint
  not solved yet): `count` goes back to 0 and the watch waits;
- never anything to read (hostile data: the pointer points at a string, the entity is no
  joint): the watch is removed with one warning (`log.tail {target: "sense"}`).

A `sets` that is no boolean field of the entity any more is dropped from the watch with one
warning; the watch goes on. Only `on`, `count` and `sets` are written, and only when they
change.

**The relay** brings the signal to the scripts of the entity's machine
([machine.md](machine.md#signals)): a watch on a member, a connector of it (a slide, a pin)
or a socket of it is heard by every script of the machine.

`sense.watch` starts a watch with `on` = the comparison now (or what it is given), so a new
watch says nothing until the value crosses.

## API

| Method | Flags | What |
|---|---|---|
| `sense.watch {entity, source, op, value, hold?, signal?, sets?, on?}` | mutates | watch a value of an entity (replaces its watch: `replaced`); answers the watch with what it reads now |
| `sense.info {entity}` | | the entity's watch: its fields, `reading` and whether the comparison `holds` now |
| `sense.list {limit?}` | | the watches by entity (default 256, 1..=2048), `count`, and how many are `on` |
| `sense.clear {entity}` | mutates | take the watch away; answers it as it was |

The inspector shows `sense.info` for a selected watch, and for the watch of a slide that holds
the selected part (the button's cap): what it watches, its reading against its value, on or off
(editor.md, "Read-outs").

Refusals name what to do: a component the world does not know (with `similar`), one the
entity does not have, a pointer at no number (or, for `sets`, at no boolean), an entity that is
no joint for a joint source, a watch on itself (`source` or `sets` the watch), a hold or a
signal name out of range, a value that is not finite.

## Hostile input

`entity.set` / `entity.patch` of a `sense.Watch` is checked by its invariants (a finite value,
hold in range, `count` below `hold`, signal names, component names and pointers, no `sets` into
the watch): what fails is refused with the field. What passes but cannot be read is removed by
the next tick with a warning; a `sets` that cannot be written is dropped from the watch. No
input panics (`hostile_watches_are_refused_or_repaired_without_a_panic`).

## State and determinism

Everything a watch is lives in its component: in every snapshot (the binary snapshot tags the
two forms of `source`; JSON tells them apart by their fields), the same natively and in wasm,
with frames or without, after a restore at any tick and through `project.save` /
`project.open` (`tests/dock_state.rs`). Readings are f32 from the world, compared in entity
order; no wall clock, no map iteration.

What the system keeps between ticks (runtime, never state) only spares it reading what did not
change: the version of the `sense.Watch` column; for a field watch, the version of its
component's column (for `core.Transform2D`, which `physics.writeback` writes in every tick at
rest too: the entity's pose itself); for a joint watch, the versions of `physics.Joint`,
`joint.Stress` and `build.Anchor` and its bodies' poses, read again while either body is
awake. A watch whose `count` is not 0 is read in every tick. A restore touches every version:
the first tick after it reads every watch.

## Cost

By the per-system clock, the test profile (gravivarg at opt-level 0), lowest of three runs of
60 frames (`what_docks_and_watches_cost_a_tick` in tests/dock_state.rs), native / wasm:

| World | `sense.update` |
|---|---|
| no watch | 0.0001 / 0.0004 ms |
| 200 watches at rest (100 heights of plugs lying on the floor, 100 forces of docks), asleep | 0.12 / 0.14 ms: no watch is read (counted: 0 in every tick); the cost is looking at each watch's keys |
| the same with 100 more whose height crosses in every tick (and 50 docks made and 50 broken a tick) | 0.16 / 0.21 ms |

At rest nothing is written (`docks_and_watches_at_rest_write_nothing`). The test bounds are
about ten times these.

## Tests

`tests/sense.rs`: a slide watch sees a cap pushed in and let go, `pressed` / `released`, heard by
the machine's script through the relay; a field watch reads numbers and booleans and sets a
boolean; a force watch sees a fuse loaded before it opens; a pin watch reads the angle and the
speed of the part on it; `hold` counts ticks in a row; hostile watches refused or repaired; the
methods list, show, replace and clear; watches of both forms through binary and JSON snapshots.
`tests/dock_state.rs`: principle 5 for `sense.watch` and `sense.clear`, the session with watches
restored at every tick, the cost.

## Known limits

- A watch reads one value of its own entity and signals that entity: a lamp hears a watch on
  a battery's charge only when both are of one machine (the relay), or through a script that
  passes the signal on.
- `force` and `torque` are what the solver reported for the last tick it worked on the joint:
  a joint whose bodies sleep reads what it last carried.
- A field is read through its JSON form (`World::get_json_at`); a watch on a large component
  costs that component's serialization when it is read.
