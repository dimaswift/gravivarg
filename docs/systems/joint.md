# Joint: one vocabulary of connectors, one connectivity rule (apps/gravivarg)

## Purpose

Everything that holds two bodies together in the workshop is a **connector** of one of nine
kinds, made by one method (`joint.make`), read by one method (`joint.info`), and followed by
one function when something asks "what is joined to this?" (`build::connected_set`, read
through `joint.connected`). A connector that is given limits **carries a load and breaks**
(`joint.Stress`, below, "Stress"). This is stage 4 of
[ADR 0009](../adr/0009-core-entities.md) (§3), parts A (the vocabulary and the rule) and B
(stress and breaking). Bending is the part that follows ("What is left").

- `apps/gravivarg/src/joint.rs`: the `joint` plugin: the API group `joint`.
- `apps/gravivarg/src/joint/stress.rs`: the plugin's one component, `joint.Stress`, its one
  system, `joint.stress` (Tick 530), and `joint.set` and `joint.break`.
- `apps/gravivarg/src/build.rs`: the components (`build.Fastener`, `build.Anchor`,
  `build.BoardPoint`), `connected_set`, `tidy`, `delete`, `follow`, the connector limit.
- `apps/gravivarg/src/connect.rs`: the makers `joint.make` shares with `build.fix`,
  `build.axle` and `build.rope` (`fasten`, `axle_as`, `rope_as`), and `build.Cable`.

Everything a connector is lives in components, so it is in every snapshot and the same
natively and in wasm. Its looks (a head, a rail, a band of rings) are entities that
`build.follow` places from that state.

## Vocabulary

A connector is the entity a player or an agent addresses: the one `joint.info`, `joint.list`,
`build.delete` and the editor's selection take.

| Kind | What it is | The connector entity | Physics joint | Made by |
|---|---|---|---|---|
| `weld` | two bodies on one layer, fixed where they touch | the joint, `build.Fastener {kind: weld}` | fixed | `joint.make`, `build.fix`, the welder item, the editor's Fix tool |
| `screw` | two bodies on layers in front of each other, fixed at a point inside both | the joint, `build.Fastener {kind: screw}` | fixed | `joint.make`, `build.fix`, the screw item, the Fix tool |
| `bolt` | as a screw, with a hexagonal head (a longer arm for its `strength`, a break effect of its own) | the joint, `build.Fastener {kind: bolt}` | fixed | `joint.make` |
| `hinge` | a part turning on a pin: today's axle, free or driven | the pin, `build.Anchor` (its lock joint comes and goes) | revolute, or fixed while its motor is parked | `joint.make`, `build.axle`, the anchor and motor items, a part seated on a pin (`build.snap`), the Axle and Motor tools |
| `slide` | a body sliding along an axis of another, or of the board, within a travel; **sprung** when it has a spring | the joint, `build.Fastener {kind: slide}` | prismatic with limits (and a position motor) | `joint.make` |
| `spring` | a spring between a point on each of two bodies, or a body and the board | the joint, `build.Fastener {kind: spring}` | spring | `joint.make` |
| `rope` | a rope of a fixed length between two points, over the points between | the rope joint, `build.Cable` | rope | `joint.make`, `build.rope`, the Rope tool |
| `dock` | **reserved**: a plug in a socket. The rules below know it and `build.Fastener {kind: dock}` is saved, but nothing makes one yet: `joint.make` refuses it with "sockets make docks" | the joint, `build.Fastener {kind: dock}` | fixed or revolute | (the dock plugin, stage 6) |
| `link` | a rope part's own joints between its segments: internal, never addressed | the joint, `build.Fastener {kind: link}` | revolute | `build.spawn {kind: "rope"}` |

`joint.info` answers two more words for joints that are no connectors: `grip` (the joint
between a hand and what it holds) and `raw` (a `physics.Joint` nothing here made).

- **The board end.** A slide or a spring made without `b` is held to the board at a point: a
  fixed body named `board_point` with `build.BoardPoint` and no shape, made with the
  connector. Nobody addresses it; it goes when the last connector on it goes (`build.delete`
  lists it in `deleted`; `tidy` removes one nothing holds). A body held to a board point
  cannot change layer (the point does not move); in stasis the editor moves the point with
  its body, as it moves a pin of the board (`editor.move`, the drag).
- **One limit.** A workshop holds at most 1024 connectors (`MAX_CONNECTORS`): pins, fasteners
  of every kind but links, and ropes. The 1 025th is refused by whatever makes it.
- **Saved order.** A snapshot stores a fastener's kind as its position in `screw, weld, link,
  bolt, slide, spring, dock`: new kinds go at the end, none is ever moved
  (`the_fastener_kinds_keep_their_saved_order`).
- **Looks**, placed by `build.follow` (Tick 520) from the joint's state, never state
  themselves beyond the entity's `core.Transform2D` and `render.Visual`:
  - screw: a round steel head, r 2.8 mm; bolt: a **six-sided** cast-steel head, r 3.4 mm;
    weld: a copper bead. Each on the body behind, where it holds.
  - slide: a flat steel **rail**, 3 mm wide, lying along the axis over the travel and 3 mm past
    each end, on the body that carries it (it turns with that body).
  - spring: a brass **band of sixteen rings**, 5 mm wide, from one end to the other, as long
    as the spring is now: one mesh modelled 100 mm long (`SPRING_DRAWN`) and scaled along
    itself, so the rings open as the spring stretches and close as it is pressed (round at
    100 mm). It is not a coil: it says where the spring pulls and how long it is now, and
    costs one instance. It does not say how far the spring is from its rest length.
    The first look was a plain brass line 1.6 mm thick; beside a rope it could not be told
    from one in a picture (both a thin tan line from a point of the board to a weight), so it
    went.
  - link, dock: nothing of their own.

  Looked at in a headless engine at the workshop's lighting, every kind in one picture, in
  stasis and after 45 ticks: the bolt's six sides read against the rod's round holes, the rail
  is a grey bar through its block and past it on both sides, the band reads as a spring and
  not as the rope hanging beside it.

## Making: `joint.make {kind, a, b?, at, ...}`

One method, marked like `build.fix` (it mutates; allowed in scripts and programs). It changes
nothing when it refuses, and says why with a hint. It returns
`{made, connector, bodies, pos, note}`: `connector` is what to pass to `joint.info` and
`build.delete`. Every kind but a rope also takes `strength` (N) or `stress {..}`: the
connector then breaks over that load, and the reply has its `stress` ("Stress", below).

Common to every kind: `a` is the first body, `at` a world point `[x, y]` in metres inside the
workshop (|x|, |y| ≤ 10 m), `b` the second body. A body is a part or anything else with a
shape (the bench): not a hand, a tool item, a pin, a fastener or a rope. **A parameter of
another kind is refused**, with what the kind takes and an example; so is an unknown field.

| Kind | Takes | The physical rule (a refusal names it) |
|---|---|---|
| `weld` | `b` | `a` and `b` on **one layer** (the bench, on every layer, counts as that one), both within 12 mm of `at`: point at the seam |
| `screw`, `bolt` | `b` | `a` and `b` on **adjacent layers**, `at` **inside both** (within 3.5 mm of each shape). Either order: the head sits on the one in front |
| `hinge` | `b?`, `motor?`, `speed?`, `max_torque?` | `a` is the part that turns; it turns on the body **right behind it** at `at` (layer − 1), or on the board when nothing is there. `b` is only checked: naming another body is refused with the one it would be on. The rest is `build.axle`'s (through the part's hub or nearest hole; a motor made here starts parked unless `speed` is given) |
| `slide` | `b?`, `axis`, `travel`, `spring?` | `a` slides, `b` carries the rail; same or adjacent layers; `at` on `a`. Without `b`: on the board. `axis` is a direction in the world as it is now (any length but 0); `travel: [lo, hi]` m along it from where `a` is now, `lo ≤ 0 ≤ hi`, at least 0.1 mm end to end, at most 1 m either way. `spring: {stiffness, damping, rest?}`: N/m within (0, 1e6], N·s/m within 0..=1e4, `rest` within the travel (default 0: where it was made) |
| `spring` | `b?`, `at_b`, `stiffness`, `damping?`, `rest_length?` | its ends: `at` on `a`, `at_b` on `b` (same or adjacent layers) or, without `b`, a point of the board; at most 1 m apart. `stiffness` 0..=1e6 N/m, `damping` 0..=1e4 N·s/m (default 0), one of them more than 0; `rest_length` 0..=1 m (default: the distance now) |
| `rope` | `b?`, `at_b`, `via?`, `slack?` | from `at` on `a` to `at_b` on `b`, or to what `build.rope` finds at `at_b` (a part, the bench, else the board). The rest is `build.rope`'s |
| `dock`, `link` | | refused: sockets make docks; a link comes with its rope |

What every kind refuses the same way: a body that is gone (NOT_FOUND), a body joined to
itself, two bodies neither of which can move, a point that is not finite or outside the
workshop, a second fixing where two bodies are already fixed (with the `fastener`), a fixing
between two bodies that turn on each other (with the `pin`), and the 1 025th connector.

Examples an agent can send (ids from `build.spawn` or `build.state`):

```
call build.spawn {kind: "block", pos: [0.10, 0.10], layer: 1}     # → 3v0
call build.spawn {kind: "block", pos: [0.13, 0.10], layer: 1}     # → 4v0
call joint.make {kind: "weld",  a: "3v0", b: "4v0", at: [0.115, 0.10]}

call build.spawn {kind: "rod_7", pos: [0, 0.2], layer: 0}         # → 6v0
call build.spawn {kind: "rod_7", pos: [0, 0.2], layer: 1}         # → 7v0, right in front
call joint.make {kind: "screw", a: "7v0", b: "6v0", at: [-0.02, 0.2]}
call joint.make {kind: "bolt",  a: "6v0", b: "7v0", at: [0.02, 0.2]}

call build.spawn {kind: "wheel", pos: [0.2, 0.1], layer: 1}       # → 10v0
call joint.make {kind: "hinge", a: "10v0", at: [0.2, 0.1], motor: true, speed: 2.0}

# a block on a level rail on the board, 2 cm left to 3 cm right, with a spring back to 1 cm:
call joint.make {kind: "slide", a: "3v0", at: [0.10, 0.10], axis: [1, 0], travel: [-0.02, 0.03],
                 spring: {stiffness: 40, damping: 0.5, rest: 0.01}}

# a block hanging on a spring from a point of the board 10 cm above it:
call joint.make {kind: "spring", a: "3v0", at: [0.10, 0.10], at_b: [0.10, 0.20],
                 stiffness: 20, damping: 0.2}

call joint.make {kind: "rope", a: "3v0", at: [0.10, 0.106], at_b: [0.10, 0.30], slack: 0.01}
```

- **A slide** is a prismatic joint whose first body carries the rail (`b`, or the board
  point) and whose second is `a`. The axis is kept in the carrier's frame: the rail turns with
  it. The two do not collide with each other. Along the axis `a` is free between the ends of
  its travel (hard stops); across it and in angle it is held.
- **A sprung slide** has a position motor whose gains are forces (`MotorModel::Force`): it
  pushes `stiffness × (rest − position) − damping × speed` newtons along the axis, whatever
  the masses. A block of mass m on an upright sprung slide rests `m·g / stiffness` below
  `rest` (measured: within 0.4 mm of it for a 6 g block on 3 N/m at the workshop's gravity,
  `a_sprung_slide_rests_where_its_spring_says`).
- **A spring** pulls its two ends toward `rest_length` apart with `stiffness` N per metre and
  `damping` N per m/s, along the line between them; it does not hold an angle. Its two bodies
  still collide with each other. A weight m hangs `m·g / stiffness` below the rest length and
  the spring reports m·g as its load (both within 3 %,
  `a_spring_carries_a_weight_as_its_stiffness_says`).
- **The short forms** go the same way: `build.fix` finds the two bodies by pointing and then
  makes the weld or the screw through the function `joint.make` uses (`connect::fasten`), as do
  the welder and screw items and the editor's Fix tool; `build.axle` and the hinge share
  `connect::axle_as`; `build.rope` and the rope share `connect::rope_as`. One difference is
  kept on purpose: `build.fix` screws a part to what lies behind it on **any** layer behind
  (through the layers between); `joint.make {kind: "screw"}` joins adjacent layers only and
  says so.

## Reading

| Method | Returns |
|---|---|
| `joint.info {joint}` | `{connector, kind, joint, physics, a, b, pos, layers: [a's, b's], load: {force: [x, y], magnitude, torque, solved}, stress?}` |
| `joint.list {entity?}` | `{connectors: [{connector, kind, a, b, pos, stress?}], count, max}`: every connector, or those on one body; pins first, then fasteners, then ropes, each by entity (the order does not change when another connector is deleted); links are not listed |
| `joint.connected {entity, rule}` | `{rule, bodies, connectors, cut, max}` (below) |

- `joint` may be the connector or a raw joint: a pin's **lock joint answers as its hinge**
  (`connector` is the pin, `joint` the lock), a stretch of a rope's drawing as its rope, a
  hand's grip joint as kind `grip`, any other `physics.Joint` as kind `raw`. Something that is
  no joint is refused with a hint (`joint.list` lists them).
- `a` and `b` are the physics joint's two bodies: for a hinge the host (null: the board) and
  the part; for a screw or a bolt the one behind and the one in front; for a slide the
  carrier (a board point: its `layers` entry is null) and the slider; for a rope and for a
  rope listed by `joint.list`, what its two ends are tied to (null: a point of the board).
- `load` is what the joint carried in the last tick (`PhysicsState::joint_load`,
  [physics.md](physics.md#joint-load-the-force-and-torque-a-joint-carries)): the force in N
  it put on its second body, `magnitude` its length, the torque in N·m about its anchor
  there, and `solved: false` when the joint was not solved in that tick (asleep, new, or no
  joint: an empty pin). For a **rope** the load is its **tension**: a 40 g weight hanging on
  one reads m·g within 3 % (`a_rope_carries_its_load_as_tension`). A number that is not finite
  is reported as 0.
- `stress` is there when the connector has a `joint.Stress`: its limits, the load and the
  peak the stress system keeps (sizes), the count and the quiet ticks left ("Stress", below).
  **Without a Stress the key is left out**, so a world that has none answers as it did. The
  `load` above is the physics joint's of the last tick, with its direction; `stress.load` is
  the last one that was solved, which a sleeping connector keeps.
- Every method declares its result (`rpc.discover {"method": "joint.info"}`, `help("joint")`):
  `apps/gravivarg/src/results.rs`, checked against real replies by
  `apps/gravivarg/tests/api_results.rs`.

## One connectivity rule: `build::connected_set(world, root, rule)`

The only function that answers "what is joined to this". It replaced `build::group_of` (layer
changes) and `editor::rigid_set` (moves in stasis), which are kept as oracles in
`apps/gravivarg/tests/oracle/`.

| Rule | Follows | Used by |
|---|---|---|
| `fastened` | welds, screws, bolts, links, slides, springs, docks | which pins may take a part (`lock_fits`); inside the others |
| `carried` | fastened, and **one way** through pins: from a host (or from the pin) to the part that turns on it, never from a part to the host of its pin | layer changes: `build.snap`, `hand.hop`, `hand.snap`, `editor.layer` |
| `bound` | fastened but docks, and hinges **both ways**; not ropes | machines (stage 5) |
| `tied` | bound, and ropes (between bodies that can move), docks, and the hands that grip a member (the hand goes with what it holds, not the other way round) | moves in stasis: `editor.move` and the drag, the selection's outline, `editor.state`'s `set` |

A picture in words (`machine()` in `tests/joint_sets.rs` builds it, and
`the_four_rules_follow_what_they_say` asks every rule from every side):

```
  weight ~~rope~~ chassis ==spring== sprung block      chassis --dock-- docked block  <- a hand holds it
                  /   |   \
           (pin a) (board pin) (pin b)      the chassis turns on a pin of the board,
              |                   |         the two wheels on two pins of the chassis
           wheel a             wheel b
              | weld
             cap
```

| Asked about | `fastened` | `carried` | `bound` | `tied` |
|---|---|---|---|---|
| the chassis | chassis, sprung, docked | + wheel a, wheel b, cap | chassis, sprung, both wheels, cap (not docked) | everything: + docked, weight, the hand |
| wheel a | wheel a, cap | wheel a, cap | as the chassis | as the chassis |
| wheel b | wheel b | wheel b | as the chassis | as the chassis |
| the docked block | as the chassis | as the chassis | itself | as the chassis |
| the weight | itself | itself | itself | as the chassis |
| the hand | itself | itself | itself | itself |

- **Bodies and connectors.** The answer is `bodies` (sorted) and `connectors` (sorted): the
  fasteners, pins and ropes the rule followed inside the set. A pin is a connector, not a body:
  what moves pins with their bodies asks for `Connected::bodies_and_pins` (the editor).
- **Asked about a connector**, the set starts from what the rule lets it join: a weld's two
  bodies; a pin's part by `carried`, its host and part by `bound` and `tied`, nothing by
  `fastened`; a rope's ties by `tied`, nothing by the others. The connector is listed either
  way. (The editor keeps one difference: a selected fastener or rope moves alone, that is not
  at all; `editor::moving_set`.)
- **What is gone is not followed**: a fastener one of whose bodies was despawned joins nothing
  (it goes at the next tick).
- **The cap.** A set holds at most 2 048 bodies and 2 048 connectors (`MAX_SET`). Past it the
  walk stops and the answer says `cut: true`; nothing is cut silently: `build.snap`, the hop
  and `editor.move` refuse a cut set whole ("more than 2048 bodies or connectors are joined to
  it") instead of moving a part of it. No `build.*` or `joint.*` method can make a set that
  large (1 024 parts, 1 024 connectors): it takes bodies and joints put there as data
  (`a_set_past_the_cap_is_cut_and_says_so`).
- **Cost.** One pass over the fasteners, pins, ropes and hands builds an index by body (a
  sorted list of `(body, connector)`), then one walk that finds a body's connectors by
  bisection: proportional to bodies + connectors, times the logarithm. Measured below.

### Layer changes take what a body carries

The one change of behaviour of this stage. A layer change (`build.snap`, a hop with a held
part, `editor.layer`) moves the `carried` set:

- **Holding a chassis and hopping takes its pins, its wheels and what is fastened to the
  wheels along**, each one layer further, the wheels still on their axles (the same locks). It
  was refused before ("blocked by" the wheel: a host could not leave the layer behind its
  parts).
- **Holding a wheel and hopping pulls it off its axle**, as before, with what is fastened to
  the wheel. A wheel still cannot land on the body it turned on.
- **All of them or none.** Every member needs room where it goes (the checks are the ones
  that were there: each body against what is on its new layer and does not move with it); one
  body in the way refuses the whole move with `blocked_by`, and no layer past the last
  (`there is no layer 8`) either.
- A body **held to the board** by a slide or a spring does not change layer, and neither does
  what is fastened to it: refused with the board point. A chassis that turns on **a pin of the
  board** comes off that pin (it is listed in `released`) and takes its own wheels along; the
  board's pin stays.
- A connector is no body: `build.snap` of a pin, a fastener or a rope is refused ("it goes
  where its bodies go").

## Stress: a connector carries a load and breaks (`joint.Stress`)

A connector with a `joint.Stress` is judged by the load it carries. **A connector without one
never breaks**, and nothing about it changed: the scenes of before this part behave and hash
as they did. The component sits on the **connector** (a fastener's joint entity, a hinge's
pin), so a hinge keeps it while its lock joint comes and goes.

| Field | | |
|---|---|---|
| `break_force?` | limit | N, 1e-9..=1e6. Left out: no force breaks it |
| `break_torque?` | limit | N·m about the connector's point, 1e-9..=1e6. Left out: no torque breaks it. **Not counted for a hinge** (a parked motor holds whatever torque it is given, a free hinge carries none) **and a spring** (it pulls along its line) |
| `hold` | limit | the ticks in a row the load must be over a limit, 1..=600, default 2. A tick at k times the limit counts as k ticks |
| `effect?` | limit | the effect a break plays, instead of `break_<kind>` (1 to 64 bytes) |
| `yield_torque?`, `bend_rate`, `max_bend?`, `bent` | reserved | **bending, the next part of the stage. They are in the layout and checked (1e-9..=1e6 N·m; 0..=100 rad/s; up to a turn; within a turn either way), and nothing reads or writes them: a weld with a `yield_torque` does not bend yet** |
| `load {force, torque}` | state | what it carried in the last tick the solver worked on it: sizes, N and N·m |
| `peak {force, torque}` | state | the largest of each since it was made, or since `joint.set {reset_peak: true}` |
| `over` | state | the count, 0..=`hold`. At `hold` the next `joint.stress` breaks it (`joint.break` writes that) |
| `quiet` | state, **added for the rule against false breaks** | solved ticks left in which the load is read and not counted, 0..=600: 4 for a Stress that is new (also the default of a Stress read from data that does not state it) and for a hinge whose part was just put on. A scene states more for a structure that settles for longer, 0 for one that is to be judged from its first tick |
| `joint?` | state, **added for the same rule** | a hinge's only: the lock joint the count is of. Another joint on the pin (the part was taken off and put on) starts the count and the quiet ticks anew |

Every field is checked whenever a Stress is read (`entity.spawn`, `entity.set`,
`entity.patch`, a scene, a kind file, a snapshot): a limit of 0, a negative one, NaN,
infinity, a `hold` of 0, an `over` past 600 or an unknown field refuse the whole value with
the range. A Stress on something that is no connector (a part, a rope, a rope's link) is
state and is never read.

**What each kind is judged by**

| Kind | Force | Torque | `strength` (N) gives |
|---|---|---|---|
| weld | yes | yes | `break_force` = strength, `break_torque` = strength × 5.5 mm (the bead across the seam of two strips 11 mm wide: half its length) |
| screw | yes | yes | × 2.8 mm (the radius of its head, as drawn) |
| bolt | yes | yes | × 3.4 mm |
| slide | yes | yes | × 6 mm (as far as the rail runs past the travel) |
| hinge | yes | **no** | `break_force` only |
| spring | yes | **no** (it carries none) | `break_force` only |
| rope | does not break | | refused: "a rope does not break: it takes no limits"; `joint.info` reads its tension (`load.magnitude`) |

`strength` is the short form and a statement about the kind, not about the load: a weld that
holds a 111 mm rod level by its end carries the rod's weight as a force and its weight times
55.5 mm as a torque, ten times what its arm of 5.5 mm takes at that force, so it needs a
strength of more than ten times the rod's weight (`a_strength_holds_by_the_arm_of_its_kind`).
Stating `stress {break_force, break_torque}` gives each limit on its own.

### The system: `joint.stress` (Tick 530)

After the physics write-back (510) and `build.follow` (520), for every connector with a
Stress whose joint the solver worked on in this tick:

1. `load` is the size of the force and of the torque `PhysicsState::joint_load` measured
   (physics.md); `peak` rises to it.
2. While `quiet` is more than 0 it goes down by one and nothing is counted.
3. Otherwise the load is compared with the limits: r = the larger of force / `break_force`
   and (where the torque counts) torque / `break_torque`. At r ≤ 1 `over` goes back to 0.
   Over it, `over` rises by the whole part of r (at least 1, at most to `hold`).
4. At `over` = `hold` the connector **breaks in this tick**.

**A joint that sleeps is not read, not counted and not written**: a world at rest does not
touch the store (600 ticks, `a_connector_at_rest_writes_nothing`), and `joint.info` shows the
last load that was solved. With no Stress in the world the system returns at once.

So a new connector whose load is over its limit breaks in **tick 6** after it was made (four
quiet ticks, then two counted), in **tick 5** when the load is twice the limit or more, and a
connector that already has a Stress, given a limit under its load by `joint.set`, two ticks
later (in the next tick at twice the limit or more). Several that are due in one tick break the most overloaded first, then by entity:
that is the order of their signals and effects.

**Breaking** (`break_now`):

- a **fastener** (weld, screw, bolt, slide, spring) is removed, with its mark; a board point
  it was the last connector of goes too;
- a **hinge frees its part and keeps its pin**, and the pin keeps its Stress with the limits
  (`over` back to 0). Nothing puts the part back on: it falls off the pin. A part seated on
  the pin later is judged anew, after four quiet ticks;
- the signal **`joint_broke {joint, kind, pos, a, b, force, torque}`** goes to both bodies
  (`a` or `b` null: the board; one signal when there is one body): `joint` is the connector
  (gone already for a fastener), `pos` its point, `force` and `torque` the load that broke
  it. A script on a body hears it as `on_joint_broke(self, data)` in the same tick (PostTick
  900);
- the **effect** plays at the point, on the layer of the connector (a pin's own; for a
  fastener the front one of its two bodies): the Stress's `effect`,
  else `break_<kind>` when the effects table has it, else `break`
  ([effect.md](effect.md#content-packagescoretableseffectsjson)). Its strength is 0.7 at the
  limit and rises to 1 at twice the limit (0.7 for `joint.break`). Effects are derived and
  never state: the table decides the name that is played and nothing else.

**The parts do not fly apart.** A break removes a constraint and adds no impulse. Measured
over the 30 ticks after a break, for a weld, a weld with a weight on the beam, a screw and a
hinge, with the workshop's settings and with the defaults: the freed part moves at no more
than 1.0000 of free fall (g·t), turns at no more than 0.00001 rad/s, and what held it does
not move (`a_break_under_a_static_load_lets_go_and_throws_nothing`).

### No false breaks

The load `gv_physics` reports is exact at rest and for one joint. What is not the load a
connector will carry is what it reads in the ticks in which a structure that was **made in
one go** finds its balance: with rapier's default solver (one step of four iterations)
already two joints that share a load, with the workshop's settings only long chains (the
second table). Measured: a connector with limits a tenth over its static load, made or changed
in every way the workshop has, read in each of the next 120 ticks (60 for the landing). F
and T are the worst force and torque as multiples of the static load (a hinge is read by
force alone); "over" lists the ticks in which the load was more than 10 % over; "counted" is
the highest `over` reached (`hold` is 2).
`nothing_breaks_that_was_only_made_moved_restored_or_woken` prints and asserts the table;
natively and in wasm it is the same to the digit.

| What was done | Workshop settings: F, T, over, counted | Defaults: F, T, over, counted |
|---|---|---|
| `joint.make`: a weld | 1.000, 1.000, none, 0 | 1.000, 1.000, none, 0 |
| `joint.make`: two welds at once (a beam on a post, a weight on its end) | 1.001, 1.001, none, 0 | **1.280, 1.349**, ticks 2 and 3, 0 |
| `joint.make`: a hinge on a parked motor | 1.000, none, 0 | 1.078, none, 0 |
| `joint.make`: a weld on what the motor holds | 1.000, 1.000, none, 0 | **1.256, 1.277**, ticks 1 and 2, 0 |
| a kind file: a screw item with a Stress, used | 1.000, 1.000, none, 0 | **1.279, 1.312**, tick 1, 0 |
| a scene file loaded | 1.000, 1.000, none, 0 | 1.000, 1.000, none, 0 |
| restored from a snapshot | 1.000, 1.000, none, 0 | 1.000, 1.000, none, 0 |
| woken (asleep after 200 ticks, then an impulse of 1e-9 N·s) | 1.000, 1.000, none, 0 | 1.000, 1.000, none, 0 |
| layer change (`build.snap` of both bodies), awake | 1.000, 1.000, none, 0 | 1.001, 1.001, none, 0 |
| layer change, asleep | 1.000, 1.000, none, 0 | 1.000, 1.000, none, 0 |
| `editor.move` and turn in stasis, then play: the hinge | 1.000, none, 0 | 1.020, none, 0 |
| `editor.move` and turn in stasis, then play: the weld | 1.000, 1.000, none, 0 | 1.065, 1.070, none, 0 |
| the workshop's scale changed (gravity doubles, to what the limits are a tenth over) | 1.000, 1.000, none, 0 | 1.000, 1.000, none, 0 |
| a lock made anew on a hinge (the part taken a layer forward and seated again) | 1.000, none, 0 | 1.000, none, 0 |
| a lock made anew on a parked motor | 1.000, none, 0 | 1.000, none, 0 |
| *set down from 0.2 mm with a weld on it (a landing: a real blow, below)* | *2.997, 2.996, tick 3, 0* | *2.287, 2.415, every second tick from 2 to 21, 1* |

What the numbers say, and the rule that follows from them:

- **With the workshop's settings nothing in this table settles**: every row but the landing
  is within 0.1 % of the static load from the first solved tick. No rule would be needed for
  them.
- **With the defaults a structure made in one go reads up to 1.35 times its load for its
  first three ticks** (two joints that share a load start by pushing against each other), and
  never after tick 3 in anything of this table. So a Stress that is **new** reads the load
  for `QUIET_TICKS` = 4 solved ticks without counting it: one more than the worst that was
  seen. The ticks are counted in solved ticks, so a connector made asleep waits them when it
  wakes.
- **A hinge whose lock joint is another one than the count is of** (the part was taken off
  and put on) starts its count anew and waits at least four ticks: the count was of a joint
  that is gone.
- **Everything else needs no rule, by measurement**: a restore, a wake, a scene load, a
  layer change, a move in stasis and a scale change read the static load at once. A layer
  change and a move keep the joint entity, so the count goes on and nothing waits.
- **`hold` passes over a single tick** that is over the limit and under twice it, which is
  what the bouncing of the defaults' solver looks like (the landing row: every second tick).
- The test asserts: workshop, worst under 1.02 and no tick over; defaults, worst under 1.45
  and never two counted ticks in a row over; `over` under `hold` everywhere.

The cost of the rule: a new connector that is really overloaded breaks four ticks (67 ms)
later than it could, and `joint.set` on a connector that already has a Stress does not wait.

**What the rule does not cover: a long chain made in one go.** A solver that cannot hold n
joints in series rigid in one tick lets the chain give like something elastic, and a load
put on something elastic all at once reaches **twice** its static value (the textbook factor
of a suddenly applied load). That is a load, the links carry it, and it lasts far longer
than any fixed number of quiet ticks. Chains of n blocks welded one under the other, made in
one go under gravity and read for 600 ticks; "break" is how many links break when each has a
limit 10 % over what hangs on it and the four quiet ticks of a new Stress
(`a_long_chain_made_in_one_go_reads_up_to_twice_its_load_while_it_settles` prints the rows
and asserts where the rule ends):

| Links in series | Workshop settings: worst, ticks more than 10 % over, break | Defaults: worst, ticks over, break |
|---|---|---|
| 2 | 1.000, none, 0 | 1.133, tick 1, 0 |
| 4 | 1.000, none, 0 | 1.402, ticks 1 to 2, 0 |
| 8 | 1.019, none, 0 | 1.702, ticks 3 to 13, **all 8** |
| 16 | 1.477, ticks 2 to 3, 0 | 1.914, ticks 5 to 57, **all 16** |
| 32 | 1.796, ticks 3 to 21, **all 32** | 1.991, ticks 9 to 243, **all 32** |
| 64 | 1.961, ticks 5 to 74 (within 2 % from tick 108), **all 64**, the first in tick 6 | 2.000, tick 17 to past tick 600, **all 64**, the first in tick 18 |

So the four quiet ticks cover **up to sixteen connectors in series with the workshop's
settings and up to four with the defaults**. A longer chain made in one go with limits
within a factor of two of its load breaks when the simulation starts. What to do, in the
order of preference: give it limits of more than twice its load (a `strength` is a property
of the connector, not a tenth over today's load); or state `quiet` for as long as it settles
(64 links with `quiet: 150` hang, workshop settings); or make it without limits and give
them with `joint.set` once it hangs still (the gate's chain tests do that, with damping).
This is open ("Known limits"): no rule was found that tells this load from a real one.

### It does break: real overloads

Each with the workshop's settings and with the defaults (`tests/joint_stress.rs` is the
analytic gate, `tests/joint_stress_rules.rs` the rest):

| Case | What is asserted | Measured |
|---|---|---|
| A beam (m, L) welded by its end to a post | holds for 600 ticks, asleep and kept awake, with limits 10 % over m·g and m·g·L/2; with the force limit 10 % under, or the torque limit 10 % under, it breaks and `joint_broke` carries the load (the force within 1 %, the torque within 2 %); the load and the peak it shows while it holds are within the same | breaks in tick 6, both rigs |
| The same with a weight (M) on the beam's end | by (m + M)·g and m·g·L/2 + M·g·d | tick 6 (workshop), tick 7 (defaults: two welds made in one go, the count starts a tick later; the signal carries up to 4 % more than the static load) |
| A screw, and a bolt, between two layers | by the weight of what hangs on it and that weight times the 20 mm to its middle | within ticks 6 to 9 (what the test allows two connectors made in one go) |
| A hinge | by force only: the rod falls off, the pin stays with its limits; a parked motor holds a moment a million times a torque limit written raw into its Stress | tick 6 |
| A chain of 64 welds with a weight in it, one limit for all (between the loads of the links above and under the weight) | the 33 links from the weight up are over it, the 31 under it never break; the top two carry more than twice the limit and break first, the top one before the other | links 0 and 1 in tick 5; in tick 6 the links that still read over the limit as the release travels down: 16 to 32 (workshop), 6 to 32 (defaults) |
| The same chain, every link 10 % over what hangs on it but four 10 % under | exactly those four break, in the tick their count is full; with every limit 10 % over the chain hangs for 600 ticks | links 5, 20, 40, 63 in tick 6; the defaults also break links 55 to 61 in tick 12 ("Known limits") |
| A hand pulls a part off (workshop settings) | a hand pulls with 5 N at most. It grips a rod welded with a strength of 2 N (gripping breaks nothing) and pulls along it: the weld breaks and the hand takes the rod away; a weld of 100 N keeps the rod where it is and reads the pull | pulled off in the tick the pull came on (tick 45), the signal carrying 5.00 N: 2.5 times the limit breaks at once; the strong one reads 5.00 N, its peak 5.00 N |
| A motor turns against a weld | a rod on a motor (0.02 N·m) with its far end welded to a post: a gauge reads what the weld carries, and it is what the moments about the pin say (the weld's force × 105.5 mm − its torque = the motor's torque − the moment of the rod's weight, within 1 %); half of it as limits breaks and the rod turns, twice the peak holds and the motor stalls | the weld carries 0.2724 N and 0.00981 N·m (workshop), 0.1339 N and 0.00482 N·m (defaults) |
| A weight dropped on a welded beam | below | |
| A weld made with a weak welder | the welder's kind file states a Stress whose torque limit is 10 % under the rod's moment: the weld `build.use` makes with it breaks under the rod, with the effect the file names | within ticks 6 to 9 |
| A spring; a slide | a spring whose strength is half the weight on it breaks (by force); a slide by force and torque, with the effect `break` | spring: tick 6 at 0.97 of the weight (workshop), tick 5 at 1.24 (defaults); the swing of a spring that holds peaks at 1.43 and 1.35 of the weight |

**What `hold: 2` does to blows.** A blow is over in one tick. A weight of 40 g dropped 5 cm on
the end of a welded beam loads the weld, in the tick it lands, with **37.9 times** what the
beam weighs (workshop; the ticks after it: 1.0, 4.4, 2.9, 2.8, 2.8 ...) or **12.4 times**
(defaults; then 1.0 for six ticks and 12.1: it bounces). With `hold: 2`:

- a limit of half the blow or less (blow / 2.02, blow / 3) **breaks in the blow's tick**,
  and `joint_broke` carries the blow: a tick at twice the limit counts as two;
- a limit between half the blow and the blow (blow / 1.98, blow / 1.5) **holds**: one tick
  over the limit is not `hold` ticks. The weld shows the blow in `peak`;
- the same limit with **`hold: 1` breaks in the blow's tick**.

So with the default `hold` a connector survives blows of up to twice its limit and breaks at
once from stronger ones; a static overload of any size breaks it in two ticks. A connector
that is to give way to any blow over its limit takes `hold: 1`, and accepts that a single
tick of solver noise can break it; one that is to shrug off blows takes a longer `hold`
(`a_blow_of_twice_the_limit_breaks_at_once_and_a_weaker_one_only_with_hold_1`).

### API

| Method | Params | |
|---|---|---|
| `joint.make` | `strength?` (N, 1e-6..=1e6) or `stress? {break_force?, break_torque?, hold?, effect?, quiet?}` | every kind but a rope. Checked before anything is made; the reply has `stress` |
| `joint.set` | `joint`, `strength?` \| `stress?`, `reset_peak?` | give a connector limits, change them, or take them away (`stress: null`: it never breaks and its load is not kept). `stress` states every limit: what is left out is not a limit, and `stress: {}` is a **gauge** (load and peak are kept, nothing breaks it). `strength` keeps `hold` and `effect`. The count starts anew, what was read stays, the bodies are woken → `{connector, kind, stress}` (`stress` null when taken away) |
| `joint.break` | `joint` | the connector is over its limit as of now: **the next tick** breaks it (the count is state; it breaks asleep too, and with or without limits) → `{connector, kind, over, hold}`. Refused for a rope, a link, and a pin with nothing on it |
| `joint.info`, `joint.list` | | `stress: {break_force, break_torque, hold, effect, load {force, torque}, peak {force, torque}, over, quiet}` on a connector that has a Stress; **the key is left out when it has none** |

```
call joint.make {kind: "weld", a: "3v0", b: "4v0", at: [0.115, 0.10], strength: 0.5}
call joint.make {kind: "hinge", a: "10v0", at: [0.2, 0.1], stress: {break_force: 0.3, hold: 1}}
call joint.set  {joint: "12v0", stress: {break_force: 0.05, break_torque: 0.002, effect: "break_bolt"}}
call joint.set  {joint: "12v0", stress: {}}          # a gauge: read load and peak, never break
call joint.set  {joint: "12v0", reset_peak: true}
call joint.break {joint: "12v0"}                     # gone after the next tick
```

- All three mutate and are allowed in scripts and programs, as `joint.make` is. In Luau
  **`break` is a keyword**: `joint.break{...}` does not parse. Write
  `joint["break"]{joint = id}`, or `gv.call("joint.break", {joint = id})` in a script.
- **Inside a tick or between two**, what they write is components: a script's `on_tick` (Tick
  100) that calls `joint.break` sees the connector go in the same tick's `joint.stress`, and
  its `on_joint_broke` at the end of that tick
  (`a_script_breaks_a_connector_from_inside_a_tick`); called between ticks, each method
  leaves a state that a snapshot holds whole (`what_the_methods_write_between_ticks_is_state`:
  call, snapshot, step, hash; restore, step, the same hash and the same signals).
- **A tool item hands its limits down**: a welder, a screw, an anchor or a motor item whose
  kind file states a `joint.Stress` gives it to the connector `build.use` makes with it
  (`stress::hand_down`; the limits, `hold`, `effect` and `quiet` of the file, nothing of what
  the item's own Stress read). No shipped kind states one yet: tools get their strengths in
  stage 7.

### What the system costs

By the engine's per-system clock in the test profile (the game's own code unoptimized), 500
blocks hanging on 500 welds, the median of 60 frames, the best of three
(`the_stress_system_costs_a_small_part_of_the_tick` prints it and holds the bounds):

| | `joint.stress`, native | in wasm (node) | the bound the test holds |
|---|---|---|---|
| no Stress in the world | 0.0005 ms | 0.0011 ms | 0.02 ms |
| 500 stressed welds awake | 0.088 ms of a tick of 6.6 ms (1.3 %) | 0.097 ms of 7.9 ms (1.2 %) | 1.0 ms and 15 % of the tick |
| 500 stressed welds asleep | 0.048 ms of a tick of 4.3 ms | 0.048 ms of 3.7 ms | 0.6 ms |

Awake it is 0.18 µs a connector: a lookup of its fastener and of its joint's load, a compare.
At rest it writes nothing (0 writes of the store in 180 ticks, awake and asleep: an
unchanged load is not written). Asleep it still walks the store to find that each joint was
not solved; skipping the clone of a Stress that will not change took it from 0.068 to
0.048 ms. No budget was set for it; the bounds are ten times the measured values, so that a
loaded machine passes and a system that walks the world for every Stress does not.

## Hostile input

Nothing panics and nothing that is not finite is stored (`tests/joint.rs`):

| Input | What happens |
|---|---|
| a point or an axis with NaN or infinity (JSON `1e39` is infinity as f32), a point outside the workshop | INVALID_PARAMS, the range |
| an axis of length 0 (or under 1e-6) | INVALID_PARAMS: "must be a direction" |
| travel with `lo > hi`, not containing 0, shorter than 0.1 mm, longer than 1 m | INVALID_PARAMS with the rule |
| spring stiffness 1e30, negative, or stiffness and damping both 0; damping out of range; rest outside the travel; rest_length outside 0..=1 | INVALID_PARAMS with the range |
| ends of a spring more than 1 m apart | BAD_STATE: put the ends nearer |
| a body that is gone | NOT_FOUND |
| `a` == `b`; a hand, a tool item, a pin, a fastener as a body | BAD_STATE with what a body is |
| the 1 025th connector | BAD_STATE: "the workshop is full of connectors (1024 of 1024)" |
| a `build.Fastener` without a `physics.Joint`, on a joint from a body to itself, or of a kind its joint is not (a "weld" on a revolute joint, a "slide" on a fixed one), put there as data | read without a panic; removed at the next tick (`build.prepare`) with **one warning** each (`log.tail {target: "build"}`: "build.Fastener 12v0: a weld on a revolute joint (a weld is a fixed joint): removed (joint.make makes connectors)") |
| a connector whose body was despawned | read without a panic (its `layers` entry is null); removed at the next tick, silently: that is how a body is deleted |
| 2 049 members | `cut: true`; moves refuse it whole |
| a `joint.Stress` written as data (`entity.set`, `entity.patch`, a scene, a kind file, a snapshot) with a limit of 0, negative, under 1e-9, over 1e6 or `1e39`; `hold` 0 or 601; `quiet` or `over` 601; an effect name of 0 or 65 bytes; a load or a peak that is negative or over 1e12; a bending field out of its range; an unknown field | INVALID_PARAMS naming the field and its range, the state as it was (a type that is wrong is serde's message: "expected f32", "expected u16") |
| NaN and infinity for a limit from a script (`gv.set` with `0/0`, `1/0`) | nothing that is not finite is stored |
| the ends of every range at once (`break_force` 1e-9, `hold` 600, `quiet` 600, an effect name of 64 bytes nobody knows) | taken: 600 quiet ticks are 600 quiet ticks; an unknown effect plays nothing when it breaks (`effect.stats` counts it) |
| a `joint.Stress` on a part, a fixed body, a rope or a link, with `over` at `hold` | state nothing reads or writes: nothing breaks |
| a `joint.Stress` with `over` at `hold` on a pin with no part | nothing to break: it stays as it is |
| `joint.make` or `joint.set` with `strength` and `stress` both; `strength` 0, negative, 1e39; a `break_torque` for a hinge or a spring; limits for a rope | INVALID_PARAMS or BAD_STATE with what to pass; nothing is made, nothing changes |
| `joint.set` with nothing to set; `reset_peak` on a connector without a Stress; `stress: null` with `strength`; a part, a hand's grip or a raw joint as `joint` | refused with a hint (`joint.list` lists the connectors) |
| `joint.break` of a rope, a link, a grip, a pin with nothing on it, something that is gone | BAD_STATE or NOT_FOUND with a hint |

Stiffness 1e6 N/m with damping 1e4 N·s/m (the largest taken) on a 6 g block stays finite and
inside the workshop over 120 ticks.

## Determinism

- `joint.make` writes components only; made between two ticks it is state and nothing else:
  for each of the seven kinds, the world goes on to the same hash from a snapshot taken right
  after the call, from a slot, and in a fresh engine
  (`a_connector_made_between_ticks_is_state_and_nothing_else`; ADR 0009 principle 5).
  `joint.info`, `joint.list` and `joint.connected` change nothing.
- **Everything a connector decides is in `joint.Stress`**: the load as the system keeps it,
  the peak, the count, the quiet ticks left, the joint a hinge's count is of. `joint.stress`
  reads the physics state and that component and writes that component; the signals are
  born inside the tick; effects and sounds are derived (the effects table decides the name
  of what is played, never whether or when something breaks). So a break is the same
  natively and in wasm, with and without frames or sound, and **after a restore at any of
  its ticks**: from the tick before a limit is set under the load to five ticks after the
  part is free, a restore from every tick goes on through the same hashes and says the same
  (a weld, a hinge and a `joint.break`; both rigs:
  `a_break_is_the_same_after_a_restore_at_any_of_its_ticks`).
- `joint.make {strength | stress}`, `joint.set` and `joint.break` called between two ticks
  write components and nothing else (`what_the_methods_write_between_ticks_is_state`:
  call, snapshot, step, hash; restore, step, the same hash and the same signals).
- **A new golden, none changed.** `golden_breaks_of_a_workshop` (tests/joint_stress.rs): a
  workshop where a weld, a screw, a hinge, a spring and a link of a chain break and a second
  weld holds; the state hash after 90 ticks and the digest of the `joint_broke` signals are
  pinned for both rigs and are the same natively and in wasm (workshop settings:
  `518dea54eda23151`, signals `66c57748bada25e9`, 8 of them; defaults: `ba162ab7f95a4eb3`,
  `4c2c1302e9f89b6b`, 7). **Every golden of before this part is unchanged**: a world without
  a Stress has no `joint.Stress` column and the system returns at once.
- `connected_set` returns sorted lists, and a set that is not cut does not depend on the order
  its connectors stand in their stores (the index is sorted by body).
- **The golden hashes changed once, by the layout of one component.** `build.Fastener`'s
  kinds went from three to seven, so its layout fingerprint, which every snapshot stores next
  to the column, went from `c7b5a6615bb5e7b0` to `ef3a2f83423facdc`. Every golden state hash
  of a world that holds a fastener (the workshop's start scene has a rope part: eleven links)
  changed with it, and by nothing else: `oracle::hash_before_stage_4` puts the old fingerprint
  back into the saved bytes and gets the hash from before the stage. The golden tests assert
  it next to the new hash (the `*_BEFORE_STAGE_4` constants): the workshop scene, the
  two-player session and the rover (`tests/workshop.rs`), the crane (`tests/connect.rs`), the
  catalog's room (`tests/catalog.rs`), the seven legs of the effects session
  (`tests/effect_bounds.rs`) and the stream session (`tests/effect_stream_rules.rs`). Worlds
  without a fastener kept their hashes (the gear train: asserted both ways).

## Cost

Measured with the engine's per-system clock in the test profile
(`cargo test -p gravivarg --test perf -- --ignored --nocapture --test-threads=1
connected`), a chain of welded blocks:

| Blocks (welds) | `connected_set`, any rule | a member | `group_of` / `rigid_set` (what it replaced) | `joint.connected` | `build.snap` of the chain |
|---|---|---|---|---|---|
| 128 (127) | 0.36 ms | 1.42 µs | 0.19 ms | 0.44 ms | 0.9 ms |
| 256 (255) | 0.75 ms | 1.46 µs | 0.59 ms | 0.85 ms | 2.3 ms |
| 512 (511) | 1.62 ms | 1.59 µs | 2.0 ms | 1.78 ms | 6.5 ms |
| 1 024 (1 023) | 3.57 ms | 1.74 µs | 7.6 ms | 3.79 ms | 20 ms |

- Medians of 200 calls (20 for the old functions, 50 for the API, 6 for the snap) in the test
  profile: the game's own code is not optimized there, its dependencies are. A member is a
  body or a connector. Eight times the chain costs ten times as much (1.23 × per member: the
  logarithm of the sorted index); the functions it replaced looked at every fastener for
  every body and cost 41 times as much. Small sets cost more than before (the index covers
  every connector of the world, whatever the set), large ones less.
- The four rules cost the same on a chain (3.57 to 3.60 ms at 1 024).
- `build.snap` of the whole chain is the set once and a room check for each of its members.
- The tick with the 1 024 blocks awake (the chain falling): `build.prepare` 0.19 ms (3.0 % of
  a 6.4 ms tick; `tidy` looks at every fastener once) and `build.follow` 1.14 ms (17.8 %:
  every part's depth and every weld's mark). `build.follow` costs what it did before the
  stage: with the loop of before the stage put back it measured 1.10 and 1.13 ms, with this
  one 1.14 and 1.12 ms. Its share of this scene is large because the scene is nothing but
  parts and marks; it is an old cost worth taking down (open, not part of this stage).

## Tests

- `apps/gravivarg/tests/joint.rs` (18, native and wasm): the saved order and fingerprint;
  every kind made and read (a weld, a screw and a bolt hold; a hinge is `build.axle`'s pin and
  its lock answers as it; a slide keeps to its travel and its rail is drawn over it; a sprung
  slide rests where its spring says; a spring carries a weight as its stiffness says; a rope's
  load is its tension); lists; the editor selects, describes and deletes every kind, its rows
  keep their order, undo brings a deleted connector back with its board point; a part moves
  in stasis with its slide and its spring; dock and link refused; a parameter of another kind
  refused; the
  rule of each kind refused with what to do; numbers out of range; fasteners that are not what
  they say removed with one warning; the 1 025th connector; principle 5 for every kind;
  reading changes nothing and `joint.make` is marked as `build.fix` is.
- `apps/gravivarg/tests/joint_stress.rs` (11, native and wasm; the analytic gate, each with
  the workshop's settings and with the defaults): a welded beam holds 10 % under its limits
  and breaks 10 % over, by force and by torque, and the signal carries the load; a strength
  holds by the arm of its kind; a weight on the beam's end; a screw and a bolt between two
  layers; a hinge by force, keeping its pin; a parked motor holds any torque; the arm of each
  kind; of a chain of 64 welds the links over their limit break, the top one first; only the
  links whose limit is under what hangs on them break; a break is the same after a restore
  at any of its ticks; the golden.
- `apps/gravivarg/tests/joint_stress_rules.rs` (18, native and wasm): the table of "No false
  breaks"; a long chain made in one go reads up to twice its load, and how long a chain the
  quiet ticks cover; a weak welder's weld; a hand pulls a part off; a motor against a weld; what `hold`
  does to a blow; a break throws nothing; a connector at rest writes nothing; the most
  overloaded first and loudest; a hinge keeps its pin and its limits; a spring and a slide;
  a rope takes no limits and shows its tension; principle 5 for every method; a Stress out
  of its ranges; what the methods refuse; a script on a body counts `joint_broke`; a script
  breaks a connector from inside a tick; the cost.
- `apps/gravivarg/tests/stress/mod.rs`: what the two share (the two rigs, the beam, the
  chain, the ear for `joint_broke`).
- `apps/gravivarg/tests/effect_sound.rs`: the break sounds against the hits (effect.md).
- `apps/gravivarg/tests/joint_sets.rs` (7, native and wasm): the four rules on one machine
  from every side, against the oracles; a chassis changes layer with its wheels (by
  `build.snap` and by a hop); a wheel alone comes off; all or none, and what blocks; pins of
  the board and bodies held to it; a chain of 1 024 welded parts is one set; a set past the
  cap is cut and says so.
- `apps/gravivarg/tests/oracle/mod.rs`: `group_of` and `rigid_set` as they were, compared for
  every entity of the workshop's start scene, the rover, the gear train and the two-player
  session (`tests/workshop.rs`), the crane (`tests/connect.rs`), the machine above and the
  chain: `fastened` gives what `group_of` gave, `tied` (with its pins) what `rigid_set` gave.
- `apps/gravivarg/tests/api_results.rs`: the declared results of the `joint` group.
- `apps/gravivarg/tests/perf.rs` (`--ignored`): the cost above.

## What is left (the next parts of stage 4 and later stages)

- **Bending** (the next part of stage 4): a weld with a `yield_torque` sags before it snaps
  (`bend_rate`, `max_bend`, `bent`, the `joint_bent` signal). The four fields are in
  `joint.Stress` and checked; nothing reads them yet.
- **Tools give their strength** (stage 7): no shipped kind file states a `joint.Stress`, so
  what the welder and the screw items make never breaks unless `joint.set` says so.
- **Machines** (stage 5) are the `bound` sets.
- **Docks** (stage 6): sockets and plugs make `dock` connectors; `joint.make` will go on
  refusing them.
- **The editor has no mode for bolts, slides and springs yet** (stage 7 brings the tools):
  until then `joint.make` is the way to make them. The editor selects, describes, moves and
  deletes them like the other fasteners (editor.md).
- A slide's and a spring's parameters (axis, travel, stiffness) cannot be changed after
  making (delete and make again); `joint.set` changes the limits only.

## Known limits

- A spring is drawn as a flat band of rings, not a coil, and its rings show its length, not
  its strain (a spring made 35 mm long has narrow rings at rest); a slide's rail is drawn on
  the carrier's layer and does not show the slider's stops.
- `build.state` lists pins and fasteners in the order of their stores, which changes when one
  is deleted; `joint.list` and the inspector's rows are by entity.
- A rope's `load` is the tension of its last stretch (the rope joint runs from the last point
  it goes over to its end); friction-free pulleys make it the same along the rope.
- `joint.make {kind: "screw"}` joins adjacent layers; a screw through several layers is
  `build.fix`'s.
- The cap counts bodies and connectors separately (2 048 each); `editor::rigid_set` counted
  bodies, pins and hands together.
- **A long chain made in one go carries up to twice its load while it settles, and breaks
  if its limits are within that** ("No false breaks", the second table): more than sixteen
  connectors in series with the workshop's settings, more than four with the defaults. The
  quiet ticks do not cover it and nothing else does. Give such a chain limits of more than
  twice its load, state `quiet` (`stress: {.., quiet: 150}`), or give the limits with
  `joint.set` once it hangs still. With the defaults a chain of 64 has not come to rest
  after ten seconds.
- **The defaults' chain recoils.** With the default solver a chain of 64 links hangs
  stretched by its own weight; when links break, the pieces spring back as they fall, and a
  link of a falling piece whose limit is a few block weights breaks in the recoil (links 55
  to 61, six ticks after the four that were under their limit). That is a load and it is
  counted. Nothing that still hangs breaks, and the workshop's settings do not show it.
- **A spring that swings over its limit for one tick holds** (`hold` is two): in the golden
  workshop the spring breaks with the workshop's settings and holds with the defaults.
- **`hold: 2` lets a blow of up to twice the limit pass** ("What `hold: 2` does to blows").
- **A break is told to the two bodies, not to the connector** (a fastener is gone by then),
  and a body that was deleted in the same tick is not told.
- **`joint.break` on a hinge without limits leaves a gauge on its pin**: the Stress it wrote
  to count the break stays (no limits, `quiet` 0), so `joint.info` goes on showing the load
  of whatever is seated there next. `joint.set {stress: null}` takes it away.
- **A Stress on a rope, a link or something that is no connector is kept and never read**;
  `joint.make` and `joint.set` refuse to write one there, `entity.set` does not.
- **The load is read once a tick** (the mean over the tick's substeps): a blow shorter than a
  tick is what it averages to.
- **The arms `strength` goes by are those of the drawn marks**, not of a material: every
  weld has the arm of a bead across an 11 mm strip, whatever was welded.
