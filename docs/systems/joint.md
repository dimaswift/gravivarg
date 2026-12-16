# Joint: one vocabulary of connectors, one connectivity rule (apps/gravivarg)

## Purpose

Everything that holds two bodies together in the workshop is a **connector** of one of nine
kinds, made by one method (`joint.make`), read by one method (`joint.info`), and followed by
one function when something asks "what is joined to this?" (`build::connected_set`, read
through `joint.connected`). A connector that is given limits **carries a load and breaks**
(`joint.Stress`, below, "Stress"), and a weld, a screw or a bolt that is given a yield torque
**bends before it breaks** ("Bending"). This is stage 4 of
[ADR 0009](../adr/0009-core-entities.md) (§3): parts A (the vocabulary and the rule), B
(stress and breaking) and C (bending).

- `apps/gravivarg/src/joint.rs`: the `joint` plugin: the API group `joint`.
- `apps/gravivarg/src/joint/stress.rs`: the plugin's two components, `joint.Stress` and
  `joint.Bending`, its one system, `joint.stress` (Tick 530), and `joint.set` and
  `joint.break`.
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
| `weld` | two bodies on one layer, fixed where they touch | the joint, `build.Fastener {kind: weld}` | fixed | `joint.make`, `build.fix`, the torch (tool.md), the editor's Fix mode |
| `screw` | two bodies on layers in front of each other, fixed at a point inside both | the joint, `build.Fastener {kind: screw}` | fixed | `joint.make`, `build.fix`, the screwdriver (tool.md), the Fix mode |
| `bolt` | as a screw, with a hexagonal head (a longer arm for its `strength`, a break effect of its own) | the joint, `build.Fastener {kind: bolt}` | fixed | `joint.make`, the screwdriver with a bolt and a nut, the editor's Bolt mode |
| `hinge` | a part turning on a pin: today's axle, free or driven | the pin, `build.Anchor` (its lock joint comes and goes) | revolute, or fixed while its motor is parked | `joint.make`, `build.axle`, the anchor and motor items, a part seated on a pin (`build.snap`), the Axle and Motor modes |
| `slide` | a body sliding along an axis of another, or of the board, within a travel; **sprung** when it has a spring | the joint, `build.Fastener {kind: slide}` | prismatic with limits (and a position motor) | `joint.make`, the editor's Slide mode |
| `spring` | a spring between a point on each of two bodies, or a body and the board | the joint, `build.Fastener {kind: spring}` | spring | `joint.make`, the editor's Spring mode |
| `rope` | a rope of a fixed length between two points, over the points between | the rope joint, `build.Cable` | rope | `joint.make`, `build.rope`, the Rope mode |
| `dock` | a plug in a socket: made by the `dock` plugin ([dock.md](dock.md)) when a plug comes within reach, with a `joint.Stress` of the socket's strength; `joint.make` refuses it with "sockets make docks" | the joint, `build.Fastener {kind: dock}` | fixed | the dock plugin (stage 6) |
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
  - link, dock: nothing of their own (a dock's socket is drawn by the dock plugin,
    [dock.md](dock.md)).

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
  makes the weld or the screw through the function `joint.make` uses (`connect::fasten`), as
  does the editor's Fix mode, and a tool's join is `joint.make` itself; `build.axle` and the hinge share
  `connect::axle_as`; `build.rope` and the rope share `connect::rope_as`. One difference is
  kept on purpose: `build.fix` screws a part to what lies behind it on **any** layer behind
  (through the layers between); `joint.make {kind: "screw"}` joins adjacent layers only and
  says so. The screw item of before stage 7 did not until stage 4's review (it screwed a part
  to the body it turns on, added a screw where a bolt or a weld already held, and put its
  bodies the other way round); the screwdriver that took its place refuses what `joint.make`
  refuses, its screw kept, and its screw is `joint.make`'s, `a` behind
  (tests/fixing_tools.rs).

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
  peak the stress system keeps (sizes), the count and the quiet ticks left ("Stress", below),
  how far it has bent and whether it is bending now ("Bending").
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
| `bound` | fastened but docks, and hinges **both ways**; not ropes; **not through the ground** (a body that cannot move: the bench, a board point, a fixed body) | machines (stage 5, [machine.md](machine.md)) |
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
- **Bound and the ground** (stage 5, part B). `bound` does not go through a body that cannot
  move: two machines welded to the bench stay two machines, and the bench is no member of
  either. Asked about the ground itself, `bound` answers the ground alone. The other three
  rules are unchanged (a body that cannot move is still in their sets, and they go through it
  as before). No system asks `bound` (the machine plugin keeps its own graph of the same
  rule, `machine::Graph`), so no motion changed; the golden digest of `connected_set` against
  the old functions changed on purpose (`CONNECTED_DIGEST` in tests/joint_state.rs, from
  `a15dfa38d9439e9f` to `c5eef22607903357`, the same natively and in wasm), and a second
  digest of the answers of `fastened`, `carried` and `tied` alone (`OTHER_RULES_DIGEST`,
  `23e91773ba3d22e4`, computed on the commit before) shows that only `bound` changed
  (`the_ground_joins_no_machines`: a bench welded to one block, screwed to another and hosting
  the pin of a third binds none of them to another).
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
- **The set also takes the hosts of its pins that hang on nothing else**: a body that can
  move, with no fastener and on no pin, whose pins hold members of the set or nothing (a
  cart whose chassis turns on pins of its rear wheels). Hopping such a cart by its chassis
  or by a rear wheel took the front wheels along and left the rear ones behind, pulled off
  (stage 4 review); it takes all four now
  (`a_cart_hopped_by_its_chassis_or_a_rear_wheel_keeps_its_rear_wheels`, tests/joint_loads.rs).
  Not when the set is the root alone: a body that carries nothing comes off its pins (a
  wheel taken off its axle, as above).

## Stress: a connector carries a load and breaks (`joint.Stress`)

A connector with a `joint.Stress` is judged by the load it carries. **A connector without one
never breaks and never bends**, and nothing about it changed: the scenes of before this part
behave and hash as they did. The component sits on the **connector** (a fastener's joint
entity, a hinge's pin), so a hinge keeps it while its lock joint comes and goes.

| Field | | |
|---|---|---|
| `break_force?` | limit | N, 1e-9..=1e6. Left out: no force breaks it |
| `break_torque?` | limit | N·m about the connector's point, 1e-9..=1e6. Left out: no torque breaks it. **Not counted for a hinge** (a parked motor holds whatever torque it is given, a free hinge carries none) **and a spring** (it pulls along its line) |
| `hold` | limit | the ticks in a row the load must be over a limit, 1..=600, default 2. A tick at k times the limit counts as k ticks |
| `effect?` | limit | the effect a break plays, instead of `break_<kind>` (1 to 64 bytes) |
| `yield_torque?` | limit | weld, screw, bolt: the torque it starts to bend at, N·m, 1e-9..=1e6. Left out: it does not bend ("Bending") |
| `bend_rate` | limit | the fastest it bends, rad/s, 0..=5 (a twelfth of a radian a tick, `MAX_BEND_RATE`: "Bending adds no energy" says why); `joint.make` and `joint.set` take 1e-6..=5 and give 1 to a `yield_torque` that states none. 0, the default of a Stress written as data: it does not bend |
| `max_bend?` | limit | the bend it breaks at, rad, 1e-6..=2π. Left out: bending never breaks it |
| `bent` | state | how far it has bent, rad: the signed sum of the steps its rest angle made, within a turn either way. Only `joint.set {bent}` takes a bend out |
| `load {force, torque}` | state | what it carried in the last tick the solver worked on it: sizes, N and N·m |
| `peak {force, torque}` | state | the largest of each since it was made, or since `joint.set {reset_peak: true}` |
| `over` | state | the count, 0..=`hold`. At `hold` the next `joint.stress` breaks it (`joint.break` writes that) |
| `quiet` | state, **added for the rule against false breaks** | solved ticks left in which the load is read and not counted, 0..=600: 4 for a Stress that is new (also the default of a Stress read from data that does not state it) and for a hinge whose part was just put on. A scene states more for a structure that settles for longer, 0 for one that is to be judged from its first tick |
| `joint?` | state, **added for the same rule** | a hinge's only: the lock joint the count is of. Another joint on the pin (the part was taken off and put on) starts the count and the quiet ticks anew |

Beside it, on a connector that is bending now: **`joint.Bending {still}`** (state; `still`
0..=29: the solved ticks since its last step). It is there from the tick a bend starts until
half a second of solved ticks passed without a step, or the connector fell asleep, broke or
lost its Stress ("Bending": it is what tells a bend that goes on from one that starts). It
is a component of its own so that `joint.Stress` kept the layout of part B and a world
without a bend has no column for it.

Every field is checked whenever a Stress is read (`entity.spawn`, `entity.set`,
`entity.patch`, a scene, a kind file, a snapshot): a limit of 0, a negative one, NaN,
infinity, a `hold` of 0, an `over` past 600 or an unknown field refuse the whole value with
the range. A Stress on something that is no connector (a part, a rope, a rope's link) is
state and is never read.

**What each kind is judged by**

| Kind | Force | Torque | Bends over a `yield_torque` | `strength` (N) gives |
|---|---|---|---|---|
| weld | yes | yes | yes | `break_force` = strength, `break_torque` = strength × 5.5 mm (the bead across the seam of two strips 11 mm wide: half its length), **`yield_torque` = half the `break_torque`, `bend_rate` 1 rad/s, `max_bend` 0.5 rad** ("The short form", below) |
| screw | yes | yes | yes | × 2.8 mm (the radius of its head, as drawn); no yield torque |
| bolt | yes | yes | yes | × 3.4 mm; no yield torque |
| slide | yes | yes | refused | × 6 mm (as far as the rail runs past the travel) |
| hinge | yes | **no** | refused | `break_force` only |
| spring | yes | **no** (it carries none) | refused | `break_force` only |
| rope | does not break | | | refused: "a rope does not break: it takes no limits"; `joint.info` reads its tension (`load.magnitude`) |

`strength` is the short form and a statement about the kind, not about the load: a weld that
holds a 111 mm rod level by its end carries the rod's weight as a force and its weight times
55.5 mm as a torque, ten times what its arm of 5.5 mm takes at that force. It breaks with a
strength of under ten times the rod's weight and holds without giving from **twenty times**
(`a_strength_holds_by_the_arm_of_its_kind`); in between it sags ("Bending"). Stating `stress
{break_force, break_torque, yield_torque, ...}` gives each limit on its own, and what it
leaves out is not a limit: a weld whose `stress` states no `yield_torque` does not bend.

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
5. Otherwise, in a tick that was counted (the quiet ticks are over), a weld, a screw or a
   bolt whose torque is over its `yield_torque` **bends**: its rest angle makes one step and
   what hangs on it turns with it ("Bending", below). Past `max_bend` that is a break, in
   this tick; so is a step that would tear the connector open ("How it moves").

**Fasteners that hold one body together share its load** (`bend::shares`). Two or more
welds, screws or bolts that join the same two bodies (what does not move counts as one body,
the ground: a beam welded at both ends to two posts is such a pair), one of them with a
Stress, are judged in step 3 by their **shares** of the wrench they apply together, not by
what each joint reports. The solver hands such a load to whichever joint it solves last (a
beam welded at both ends read nothing at one end and the whole weight and the whole
cantilever moment at the other), so the share is worked out: the split of the group's force
and torque (about the middle of their points) that loads them least for their capacities,
min Σ |f|²/F² + t²/T² (F and T each one's `break_force` and `break_torque`, or the kind's arm
when not all of them state limits). A beam between two equal welds reads half its weight on
each and no torque (a rigid beam is statically indeterminate: the end moments m·g·L/12 of a
clamped beam are one answer, this is the least one); two welds whose limits are each over
half the load hold it, and a bridge welded with `strength` holds
(`a_beam_welded_at_both_ends_shares_its_weight`, `two_welds_hold_what_each_could_hold_half_of`,
`a_bridge_welded_with_strength_holds`, tests/joint_loads.rs). **A connector of such a group
does not bend**: both of its sides are held (the next section), and one of two yielding welds
side by side turning alone fought the other
(`two_welds_that_yield_side_by_side_do_not_fight`).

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
- the signal **`joint_broke {joint, kind, pos, a, b, force, torque, why, bent}`** goes to
  both bodies (`a` or `b` null: the board; one signal when there is one body): `joint` is the
  connector (gone already for a fastener), `pos` its point, `force` and `torque` the load it
  carried in the tick it broke. **`why`** is `"force"` or `"torque"` (the limit it was
  furthest over), `"bent"` (it bent as far as its `max_bend`) or `"asked"` (`joint.break`,
  or an `over` written at `hold`); `bent` is how far it had bent, rad (0 for what does not
  bend). A script on a body hears it as `on_joint_broke(self, data)` in the same tick
  (PostTick 900);
- the **effect** plays at the point, on the layer of the connector (a pin's own; for a
  fastener the front one of its two bodies): the Stress's `effect`,
  else `break_<kind>` when the effects table has it, else `break`
  ([effect.md](effect.md#content-packagescoretableseffectsjson)). Its strength is 0.7 at the
  limit and rises to 1 at twice the limit (0.7 for `joint.break` and for a break by
  bending). Effects are derived and never state: the table decides the name that is played
  and nothing else.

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
Stage 4's review tried the mean of the load since the connector was made, and of any 30
ticks, against the static load: they reach 1.2 to 1.27 and up to 1.86 of it in these chains,
which is what a real overload of a tenth or more reads too.

### A copy carries its load

A copy of a structure **at rest** is not made in one go. What a joint carries at rest is in
the poses its bodies hang in (each weld stretched by what hangs on it, see physics.md, "Limits
of the number"), and a capture (`gv_assets::scene::capture_entities`, assets.md) carries the
poses, the connectors with their `joint.Stress` (limits, `quiet`, `over`) and every other
component. Spawned beside the original (`spawn_resolved`), the copy starts where the original
is: in its first tick every link reads what hangs on it. Nothing else has to travel; no
impulse is carried, and `physics.Settings.warmstart_joints` changes nothing here (a chain of
16 made in one go, 120 ticks, on against off: the same poses to 2.4e-7 m, the top weld's load
to 1e-5 of it).

Measured (`tests/joint_copy.rs`, natively and in wasm the same to the digit): chains of n
blocks welded one under the other, settled (`settle` in tests/stress/mod.rs), given limits a
tenth over what hangs on each link (`joint.set` once they hang still, so their quiet ticks
are over and the copy counts from its first tick), captured with their post and spawned
0.1 m beside themselves; read in each of the next 600 ticks. "Off" is the largest difference
of a link from its static load over those ticks. The contrast is the same value with only
its blocks put back where `joint.make` made them (unstretched, on a layer of their own): a
chain made in one go.

| Links | Workshop settings: the copy (first solved tick, off, breaks); in the made poses | Defaults: the copy; in the made poses |
|---|---|---|
| 16 | tick 1, 0.029 %, none; **all 16 break** in tick 3 | tick 1, 0.002 %, none; **all 16** in tick 6 |
| 32 | tick 1, 0.065 %, none; **all 32** in tick 4 | tick 1, 0.026 %, none; **all 32** in tick 10 |
| 64 | tick 1, 0.033 %, none; **all 64** in tick 6 | tick 1, 0.037 %, none; **all 64**, from tick 18 |

So the bound the test asserts (2 % from the first solved tick, nothing broken in 600 ticks)
holds with a margin of thirty and more. What it does not cover: a copy of something that
**moves** (a swinging chain, a machine under way) starts at rest in the poses of the moment
(the capture carries `physics.Velocity` only where a body has one), so it starts out of its
balance like anything made in one go; and a copy turned against the gravity is a structure in
new balance, not a copy of the old one.

**The order it is made in.** The solver goes through the joints one after another (Gauss-Seidel),
in the order they were made, so a copy must be made in its original's order to be solved as the
original is: `machine.copy` and `machine.save` list its entities in the order of the original's
ids (machine.md). Made bodies first, then fasteners, then pins, a loaded cart hung by its mast
from a post (wheels on axles) broke 8 of its welds' copies with gv's defaults; in the original's
order none (`a_copy_of_a_loaded_cart_hung_from_a_post_holds_in_both_rigs`).

**Contacts are not carried.** What a copy does not carry is the solver's own state: a contact's
warm-start impulses are rapier's, not a component, so a copy's contacts (wheels on a floor)
start cold. With the workshop's settings (eight substeps) that changes nothing a weld reads
(the loaded cart's copies, a copy of a copy, a spawned kind of it, a copy while it rolls: no
weld of limits a tenth over its rest load breaks, `copies_and_spawned_kinds_of_a_loaded_cart_hold_as_the_original_does`).
With gv's defaults (one step of four iterations) a copy of the loaded cart on the floor
settles its contacts again in its first ticks and its welds read more than a tenth over their
rest load while it does: it breaks three of its five welds (one in its first tick, at 1.16 and
1.25 times their rest load for two others) where its original breaks none. It is exactly what
the original does when its physics world is rebuilt from its components (the same three welds
break, the loads of the first ticks agree to 1e-5,
`with_the_defaults_a_copy_on_the_floor_starts_as_its_original_rebuilt_from_its_components`): the
copy is exact, the warm state is missing (Known limits).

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
| A weld made with a weak torch | the torch's row of `tables/tools.json` states a Stress whose torque limit is 10 % under the rod's moment (until stage 7 the welder item's kind file did): the weld the torch makes breaks under the rod, with the effect the row names | within ticks 6 to 9 |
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

### Bending: a weld sags before it snaps

A weld, a screw or a bolt (the fixed kinds) with a **`yield_torque`** gives under a torque
over it, and stays bent. Any other kind refuses a `yield_torque` with a hint. Each claim
below is a test of `apps/gravivarg/tests/joint_bend.rs`, with the workshop's settings and
with the defaults, natively and in wasm (every number printed is the same in both to the
digit).

**The rule.** In a tick that is counted (the solver worked on the joint, its quiet ticks are
over) and in which the connector does not break, a torque τ with |τ| over the yield torque
moves the joint's rest angle by

```
step = bend_rate × dt × min(1, (|τ| − yield_torque) / yield_torque)      rad, dt = 1/60 s
```

the way the load pushes its second body. Just over the yield torque it creeps; at twice the
yield torque and more it goes at the full `bend_rate`.

- **The sign.** The load is the wrench the joint applied to its second body `b` to hold it
  (physics.md, "Joint load"); what pushes `b` is the opposite, and the rest angle is the
  angle of `b` against `a`. So the step is −sign(τ) × step. A beam welded at its left end
  sags **down**, and so does one welded at its right end, whichever of the two bodies the
  joint's second one is (`a_beam_welded_at_its_left_end_sags_down`, the four arrangements:
  the free end is 3 to 5 cm lower after 26 steps).
- **`bent`** is the signed sum of the steps: the angle `b` has turned against `a` since it
  was made straight. It is state, and it is plastic: nothing but `joint.set {bent}` takes it
  back.
- **`max_bend`**: when |`bent`| reaches it the connector **breaks in that tick**, as in
  "Breaking" above, with `why: "bent"` in `joint_broke` and the break effect at its strength
  of 0.7. Without a `max_bend` bending never breaks it, and `bent` stays within a turn
  either way (a connector bent a full turn bends no further).
- **A break has the tick.** A connector whose count is full breaks and makes no step; in
  the ticks in which its count is rising it bends
  (`a_break_says_why_and_a_bending_weld_breaks_all_the_same`: a sagging weld whose load
  doubles bends in the first of its two ticks over the break torque and breaks in the
  second, `why: "torque"`, `bent` what it was).
- **There is no `hold` for bending**: one tick over the yield torque is one step, so **a
  blow dents**. A weld that read 1.83 times its yield torque for one tick gave 0.0139 rad
  (0.80°), said `joint_bent`, creaked once and held from then on
  (`a_blow_over_the_yield_torque_dents_a_weld`). A dent is at most `bend_rate` / 60 rad for
  each tick the blow lasts.

**Where it comes to rest: the gate.** A horizontal beam (m, L) welded by one end, its yield
torque c × m·g·L/2 with c under 1 and no `max_bend`, sags until its moment has fallen to the
yield torque: m·g·(L/2)·cos(angle) = `yield_torque`, angle = acos(c). The test asks for
three degrees; measured:

| c, `bend_rate` | acos(c) | rests at (workshop settings; defaults) | off | asleep in tick |
|---|---|---|---|---|
| 0.5, 1 rad/s | 1.04720 rad (60°) | 1.04720; 1.04720 | 0.00012°; 0.00012° | 498; 497 |
| 0.8, 3 rad/s | 0.64350 rad (36.87°) | 0.64350; 0.64350 | 0.00004°; 0.00005° | 406; 403 |
| 0.95, 5 rad/s (the most) | 0.31756 rad (18.19°) | 0.31756; 0.31756 | 0.00004°; 0.00006° | 529; 522 |

On the way it follows the rule tick by tick (within 0.5 % of the rule integrated by hand
after 1, 10, 30 and 60 steps). At rest the torque the weld reads is the yield torque within
0.1 %, the world is asleep, `joint.Bending` is gone and nothing is written
(`a_beam_sags_to_where_its_moment_is_its_yield_torque`). With a yield torque **over** the
moment (c = 1.1, and 1.02 kept awake) the beam never moves: `bent` is exactly 0 and the rest
angle the one it was made with in each of 600 ticks, nothing is said or heard, and the world
goes to sleep (`a_yield_torque_over_its_moment_never_moves_it`). With a **`max_bend`** under
acos(c) (0.2, 0.5 and 1.0 rad at c = 0.5) it snaps in the tick the rule gives (ticks 17, 37
and 128, the step that reaches it), `joint_broke` goes to both bodies with `why: "bent"`,
and it creaked 4, 10 and 20 times before (`with_a_max_bend_under_that_angle_it_snaps_and_says_why`).

**How it moves: what hangs on it turns with it** (`apps/gravivarg/src/joint/bend.rs`). A step
moves the rest angle of the connector's `physics.Joint` (`physics.sync` of the next tick
hands it to the solver: the same rapier joint, none removed or made) **and turns the side
that hangs on the connector, about the connector's point, by the same angle, in the same
tick**. The side is `b` and every body joined to it by a fixed joint, a hinge or a slide
other than this connector (ropes only pull and springs give: they are not part of it); when
that reaches `a`, `a`'s side turns the other way; when it reaches both, **both sides are
held** (a closed loop: a bridge, a frame) and the connector does not bend: it holds, as a
weld without a yield torque does, and reads the load it carries. Before stage 4's review the
step only moved the rest angle and the solver brought the bodies there by correcting their
positions: a sagging block sank 6 mm into the post it was welded to, a weld bending in a
closed loop read 105 times its load (the loop fought the new angle), `joint.set {bent}` in
one read 313 times, and a weld between two moving rods snapped early
(`a_weld_that_bends_in_a_closed_loop_reads_the_load_it_carries`,
`putting_a_bend_into_a_closed_loop_is_refused`,
`a_weld_between_two_rods_sags_under_a_weight_before_it_snaps`, tests/joint_loads.rs). So:

- the load is measured in the very next tick, and it is the moment at the angle the tick
  before left (force within 1 % of m·g, torque within 1 % of m·g·(L/2)·cos(bent), in each of
  90 ticks of a sag);
- **the two parts still meet at the weld**: the weld point on the one and on the other are
  1.05e-8 m (workshop settings) and 8.3e-9 m (defaults) apart at most through 0.93 rad of
  sag, and `joint.info`'s `pos`, where the weld's mark is drawn, is that point
  (`the_joint_is_edited_in_place_and_the_parts_still_meet_at_the_weld`). The joints inside the
  side keep in the world what they give under their load (the turn is of what they hold, not
  of how they sag under it, or each would spring back);
- **a step goes down in energy: downhill, and up only as far as what pushes the side pays
  for it** (`Bender::aim`, `Lift`; stage 7, part C). The bodies a step turns keep their
  motion and the solver stops them as before, so a step that lifts them makes energy from
  nowhere unless something pays for it: in stage 4's review a rod with a 40 g weight whose
  weld yields at 0.3 % of their moment sagged a step past straight down, sprang back on the
  solver's give and was lifted a step by it, over and over, 2.1e-4 J a tick at 5 rad/s; from
  then until this part a load bent a connector downhill only. A step is made in two parts:
  - **the part the side's weight takes** (`to_the_bottom`): the way its centre of mass goes
    down, in the gravity of the moment, and no further than the bottom (the centre straight
    below the connector's point). Without gravity, or with the weight at the connector's
    point, no weight takes part and the step is made whole, whatever pushes the side. In a
    gravity, when a spring or a hand acts on the side, this part too is made only as far as
    it does not raise Π (below; halved up to four times, else no bend this tick): a weight
    that goes down while it stretches a spring by more than its fall gives is held by the
    spring (stage 7's review: a downhill bend stretched a 20 N/m spring for free, 9.4e-4 J
    over a session in the workshop). With no spring and no hand on the side it is made
    whole, as before;
  - **the rest** (a step that lifts the side, or the part past the bottom) only as far as
    the energy of what pushes the side falls, over the whole step, by at least the work of
    bending that rest: the yield torque times its angle. That energy is
    **Π = m·g·h** (the side's weight, its centre's height in the gravity of the moment)
    **+ ½·k·(L − L₀)²** for each spring with one end on the side and the other off it
    **− F·s** for each solid hand that presses on the side: F its push, s the way its point
    of contact goes along it. A hand presses when it (or what it grips) is within 2 mm
    (`PRESS_GAP`) of a body of the side and pushes into it (`layers::touching`, physics.md);
    its push is the force its drive pulls it with toward its cursor in the next tick, where
    it is and as it moves (`hand::push`: the critically damped spring of the hand, at most
    `MAX_FORCE`, 5 N), along the contact's normal, and it pays for one bend a tick. The rest
    is tried whole, then halved up to four times; when none fits, the weight's part alone is
    made. The halvings for what the step would push into or tear check the energy again;
    a series with such a side in it is made one by one ("Bends in series").

  **Why it is right.** Bending a weld plastically through dθ takes τ_y·dθ of work; a slow
  plastic bend goes as far as the work its loads do pays for that, and no further. Π is the
  potential of the loads that do sustained work on the side: its weight, a spring giving up
  its energy, a hand whose drive keeps its push up as it follows. A step that lowers Π by
  τ_y·|dθ| is one those loads bend it through, in their direction (the other way raises Π);
  past the bottom, a spring or a hand carries the side on only as far as it pays for the
  height. **Why it cannot pump**: every step lowers the side's height plus the springs'
  energy, less a hand's work, by the work of bending, and the bodies keep their motion, so
  the world never gains more than a hand's drive gives it (and a hand whose point does not
  follow is out of `PRESS_GAP` within a step). The solver's give, the side's own swing, a
  blow, a motor that turns the side through the weld and a body that merely touches it do no
  work the rule can count, so they pay for nothing: a side that nothing but its weight
  pushes is never lifted. The stage-4 pump case comes out of this rule as it came out of
  stage 4's, bit for bit, and so does every scene without a spring or a hand on a bending
  side, and every scene without gravity.

  Measured (`apps/gravivarg/tests/joint_work.rs`, the workshop's settings; the defaults,
  natively and in wasm): a solid hand under a `rod_11` welded to a post that yields at three
  times its moment, its cursor 6 cm above, bends it up 0.80 rad; 0.77 rad in four seconds
  (stage 4's rule: 0; −0.033 rad, down, with the defaults: the hand's first blow). The rod's
  height rose by 8.5e-4 J; 8.2e-3 J, the hand's drive did 0.93 J; 0.62 J of work, and the
  rod, the hand and the weld's give never held more than at the start plus the drive's work
  (3.4e-2 J; 1.8e-2 J to spare at worst). A spring pulling the rod's end up with four times
  its weight (5 cm to a point of the board above it) bends a weld that yields at twice the
  moment up 0.0997 rad; 0.0995 rad, where it rests (stage 4's rule: 0); height, motion, the
  spring and the give fall from 5.35e-3 to 5.06e-3 J (ten times that with the defaults) and
  rise in a tick by 9.2e-11 J; 9.2e-10 J at most (1.7e-8 of it). A motor at 3 rad/s lifting a
  rod welded to the end of its hub bends the weld downhill as it lifts (−0.18 rad; −1.06 rad,
  as before) and nothing gains more than its torque limit times its turn. The pump case
  gains nothing in 600 ticks (it rose in a tick by 0 J; 1.7e-7 J, 9.4e-7 of it), an L of two
  rods thrown spinning with nothing to push it bends 1.43 rad; 0.83 rad and its energy never
  rises in a tick;
- **a part does not go into the part it is welded to.** Welded bodies do not collide (a
  fastener's joint has `contacts_enabled: false`), so the step itself keeps them apart: when
  the turn about the connector's point would take the turning body deeper into its partner
  than `CLEAR` (0.1 mm) or than it already is, it turns about its deepest point in the
  partner instead (the edge it presses on: the seam opens on the far side) and the
  connector's point moves on it. When that would take the body more than `TEAR` (1 cm) off
  the connector's point, the connector **tears: it breaks in that tick, `why: "bent"`**. A
  depth past `CLEAR` may grow by 0.1 µm of rounding a step and no more. Measured
  (`a_bend_turns_a_part_on_the_edge_it_presses_on`): a 24 mm block welded by its face to a
  post turns on its lower corner, 0.028 mm deep at most (both rigs), snaps at its
  `max_bend` in tick 41 and is not pushed back up (0.0005 rad in the three ticks after);
  a `rod_11` welded by its end rolls on its faceted round end from 37.8°, 0.1035 mm deep at
  most after 400 ticks of rolling, the weld's point 1.5 mm off the rod, and rests at 62.15°
  where the weld reads its yield torque (0.1 %);
- **nor into anything else**: a step that would push a body of the side more than `CLEAR`
  deeper into a body outside it is tried at a half, a quarter, an eighth and a sixteenth, and
  not made when none fits (the bend pauses; the solver's contacts then carry the load);
- **a bending joint is never at rest**: a changed joint wakes its two bodies. At
  `bend_rate` 0.01 rad/s a beam moves a hundredth of a millimetre a tick, at 1e-10 m/s by
  the solver's account, and does not fall asleep: it is within three degrees of its end
  after 12 100 ticks, as the rule gives (12 066), bending in every tick looked at
  (`a_slow_bend_does_not_fall_asleep_before_its_end`).

**Bends in series: each body moved once** (`Bender::plan`, `Bender::series`, bend.rs; tests
in `apps/gravivarg/tests/joint_series.rs`). When the side one bend turns holds other bends
that turn in the same tick (a chain hanging on welds that all yield: the top weld's side is the
whole chain, the next one's all but the top block, and so on), turning each side in turn moves
the bottom block once for every weld above it: a chain of n blocks makes n(n+1)/2 moves a tick
(stage 4: 0.75 ms a tick at 32 blocks, 10.4 ms at 128, 39 ms at 256, of a 42 ms tick). So the
bends a tick asks for are planned first:

- **Alone.** Each bend's side is looked for as before (b's side if nothing in it is held,
  else a's, else it is held), and the search stops where it meets another bend asked for in
  this tick. A bend whose side meets none is made alone with the side found, exactly as
  before: every scene of the stage-4 tests has none in series, and none of their goldens
  changed (GOLDEN_SAGS, GOLDEN_BREAKS, the session digests, `weld_bent_workshop.png`, natively
  and in wasm).
- **The others.** Every body joined to an asked bend by joints that are not asked to bend is
  in one piece with it (a piece that holds a body that does not move, or more than `MAX_SET`
  bodies, is the ground); the asked bends join the pieces. Where the pieces of a structure
  and its bends make a tree, a bend's two sides are the two parts of the tree it joins, found
  for every bend in one walk of the tree, and its side is chosen by the same rule. A bend
  whose side holds bends that turn the part beyond them is in series with them; the
  outermost and every bend inside it are **made together**: from the outermost in, each step
  is worked out as the bend alone would work it out (to the bottom, in the gravity turned by
  what the bends above it turn in this tick; the pivot on the edge it presses on; the tear;
  the halving), then every body of the side is moved once, by the turns of all the bends
  above it composed (in f64), the joints inside keeping their gaps as they do alone; then
  each moved body is checked once at its new pose against the bodies near it (the boxes): not
  against the bodies of its own rigid part, the partner of the bend it hangs on (that bend's
  step checked it) or a body of the series it was checked against already.
- **When the moves together would push something into something** (deeper than `CLEAR` and
  deeper than it was), nothing of them is made: the bends of that series are **made one by
  one**, each alone, in the order they were asked, as before there were series, so what one
  of them would push in is not made. `perf.stats` shows it (gauge `joint.series_one_by_one`;
  `a_series_that_would_push_into_something_is_made_one_by_one`: a wall 2 mm beside a chain of
  12; the chain bends towards it and stays clear, the same after a restore).
- **What stays alone**: a structure whose bends close a loop (not a tree), and one in which
  two bends would turn the same piece (their sides overlap and neither holds the other):
  every bend of it is made alone, at the cost of before (the sum of the sides). The plans are
  made in the order of their first want.
- **The statics are those of one by one.** A chain of 16 on welds that yield at 1e-9 N·m,
  the gravity turned by π/4, comes to hang along it: the line from the post to the last
  block at 0.7847 rad from straight down (π/4 = 0.7854), its bends adding up to 0.798 rad,
  means over 2 s from the 4th second (its end sways about that: 16 welds the solver holds a
  little soft); made one by one, 0.7847 and 0.798
  (`a_chain_on_welds_that_yield_comes_to_hang_along_the_gravity`).
- `perf.stats` gauges of the last tick that bent: `joint.bends_in_series`,
  `joint.series_one_by_one` (series made one by one), `joint.bends_alone`,
  `joint.bend_boxes_refreshed` (bodies whose boxes were brought up to date),
  `joint.bend_sync_all` (1: the physics world was synced whole after the bends, see "What
  the system costs").

**Bending adds no energy.** Height and motion of the bodies through a sag and the break
that ends it, tick by tick: the sum never rises in a tick (0 of it, both rigs), and what the
height loses is gone, the work of bending the weld. The part of it that is ever motion
(`bending_adds_no_energy`):

| Scene | Workshop settings | Defaults |
|---|---|---|
| a beam alone, yield 0.5 of its moment, `max_bend` 0.4 | 1.2e-19 | 3.3e-18 |
| the beam with a 40 g weight welded on its end, yield 0.6 of the moment | 5.0e-12 (1.2e-14 J of 2.3e-3 J) | 6.0e-8 (1.4e-9 J of 2.3e-2 J) |

(Before the side turned with the step the weight's weld swung against the root's while it
gave: 1.2e-4 and 1.3e-2 of it.) The break throws nothing: in its tick the bodies have what the
sag gave them, and after it what a fall adds to that.

**How fast it may bend: `MAX_BEND_RATE` = 5 rad/s** (stage 4's review: at the 30 rad/s that
was the most, a rod with a weight on its end overshot its rest by 12° and the energy rose).
A `rod_11` with a 40 g weight welded on its end, its root weld yielding at c of the moment of
both, released level and run for 900 ticks; "rise" is the most the sum of height, motion and
what the solver's give holds in the two welds (half the load times how far each joint is
from holding) went up in a tick, as a part of the bodies' energy (1.8e-2 J workshop, 0.18 J
defaults), worst over c = 0.003, 0.05, 0.1, 0.3, 0.7, 0.9, and the furthest the rest is from
the statics, acos(c) or straight down
(`a_fast_bend_with_a_weight_comes_to_rest_and_adds_no_energy`, tests/joint_loads.rs):

| `bend_rate` | rise, workshop settings | rise, defaults | rest off the statics |
|---|---|---|---|
| 1 rad/s | 4.8e-8 | 4.8e-8 | 0.17° |
| 2 | 8.4e-8 | 2.3e-7 | 0.17° |
| 3 | 4.0e-8 | 4.2e-7 | 0.27° |
| 4 | 4.7e-8 | 1.3e-6 (2.4e-7 J, c 0.05) | 0.72° |
| 5 | 6.1e-8 | 1.2e-6 (2.2e-7 J, c 0.1) | 0.99° |
| 7 (refused) | 4.0e-8 | 3.1e-6 | 2.2° |
| 10 (refused) | 2.4e-8 | 1.3e-5 | 2.8° |
| 30 (refused) | 9.1e-7 | 3.6e-4 (6.6e-5 J) | 11.6° |

The test holds 2e-6 up to 5 rad/s and three degrees. Faster, a step moves the weight further
than the give of its weld follows in a tick, and it springs back. Height and motion alone
rise by up to 1.9e-5 of it (3.5e-6 J, defaults, c 0.05 at 4 rad/s): the give of the weight's
weld letting go of what it held as the load on it turns.

**Plastic** (`a_bend_stays_when_the_load_goes_and_joint_set_takes_it_out`). With the gravity
gone a beam that sagged 0.46 rad stays exactly there; half a second later `joint.Bending`
is gone. Under a load the other way it bends back, through straight and on (to +0.69 rad).
New limits and `reset_peak` leave `bent`. **`joint.set {joint, bent}`** is the only way
back: it puts the bend where it says (0: straight), moves the rest angle by the difference
and turns the side with it at once (as a tick's step, in steps of at most a sixtieth of a
radian, `SET_STEP`, each checked as a tick's is but not halved), ends the bend
(`joint.Bending` goes) and wakes the two bodies; the rod is level when the call returns,
with no speed, and the rest angle is the one it was made with (4.2e-7 rad off with the
workshop's settings, 2.6e-8 with the defaults, after 0.46 rad down and 0.69 rad up). It is
**refused** (BAD_STATE, the state as it was) when both sides of the connector are held ("cannot
turn: both of its sides are held (a closed loop, a body fixed twice, something fixed or held
by a hand on each side)", hint: bend one whose other side is free, or take a connector of the
loop away first), and when the turn would push a body into another or tear the connector
open, saying how far it got (`data.turned`, rad) and what to do. **Putting a bend somewhere is no blow to the weld**: half a radian in one call, under
load, reads the force and the torque of the static load exactly (1.0000 of it, both rigs) in
the tick after and the one after that; a weld with limits a tenth over its load holds
through it with its count at 0 (`putting_a_bend_somewhere_is_no_blow`). So no quiet ticks
are added. A weld
straightened under a load over its yield torque sags again, and says so again.

**The short form.** `strength` on a **weld** also gives `yield_torque` = 0.5 ×
`break_torque`, `bend_rate` = 1 rad/s and `max_bend` = 0.5 rad
(`WELD_YIELD_PART`, `DEFAULT_BEND_RATE`, `WELD_MAX_BEND`). The numbers were chosen by
looking at the workshop: a `rod_11` welded to a post with a 40 g weight screwed to its end
(5.36e-3 N·m at the weld), at the workshop's camera.

| The weld's `strength` | Its load, of its break torque | What is seen |
|---|---|---|
| 1.0 N | 97 % | sags from tick 5 and snaps in tick 39: 0.57 s, ten creaks |
| 1.3 N | 75 % | sags 29° in 1.15 s (ticks 5 to 74) and snaps: the tip goes down at about 10 cm/s, flakes fall off the bead, then the sparks of `break_weld` |
| 1.8 N | 54 % | sags and holds: 21.8° after ten seconds (22.6° by the statics), still creeping |
| 2 N and more | under 49 % | does not move (by the rule and the gate; not looked at) |

So a weld too weak for what hangs on it visibly gives for about a second and then lets go,
which is what the stage asks for; the three numbers it started from were kept. Other rates
were tried on the 97 % weld: 1.15 s at 0.5 rad/s, 0.95 s at 0.6, 0.77 s at 0.75. What
follows from the numbers: a weld made with `strength` carries a moment **without giving up
to half its break torque**, sags and holds up to 0.57 of it (cos 0.5 rad = 0.878: the moment
falls that much before `max_bend`), sags and snaps from there to the break torque, and
breaks in two ticks over it. A beam alone whose weld's break torque is a tenth over its
moment, which held in part B, now sags for 0.67 s and snaps
(`strength_gives_a_weld_a_yield_torque_and_a_screw_none`).

**A screw and a bolt get no yield torque from `strength`**: they hold or let go. A weld is
a bead of metal, and metal gives before it tears. A screw in its hole and a bolt through
two plates hold by their clamp: under a torque they either keep the parts from turning or
strip, and a fastener that slowly turned in its hole whenever a load came near its limit
would make every screwed arm of a machine droop. Their `stress {yield_torque, ...}` makes
them turn in their hole when a scene wants that (they bend by the same rule and play the
common `bend`).

**Said: `joint_bent {joint, kind, pos, a, b, torque, bent}`** goes to both bodies (as
`joint_broke` does) **in the tick a bend starts**, with the torque that bent it and the
first step, and not again while the bend goes on. A script on a body hears it as
`on_joint_bent(self, data)` in the same tick
(`a_script_on_a_body_hears_its_weld_bend_and_break`).

- **A bend goes on while it has paused for less than half a second** (`BEND_PAUSE` = 30
  solved ticks), which is what `joint.Bending {still}` counts. "The tick before made no
  step" is not that: as a sag slows down, the torque of a loaded beam wobbles around the
  yield torque and single ticks make no step. Measured on a beam with a weight welded on its
  end sagging to rest: 547 steps in 1 200 ticks, **24 of them after a tick without one**
  (gaps of one or two ticks) with the workshop's settings, 3 with the defaults. By the
  letter that is 24 bends; with the pause it is one, said once
  (`joint_bent_is_said_once_when_a_bend_starts`). A bend that starts more than half a
  second after the last step is a new one and is said again.

**Heard: the creak.** A bend plays the effect **`bend_<kind>`** when the table has it
(`bend_weld`), else the common **`bend`** (a screw, a bolt), at the connector's point: once
when the bend starts and again each time |`bent`| has passed another **0.05 rad**
(`CREAK_EVERY`: 2.9°). Both are decided from state alone (no `joint.Bending` yet; the whole
part of |`bent`| / 0.05 before and after the step), so the creaks are the same with a frame
after every tick, without frames and without any audio, and after a restore
(`it_creaks_when_it_starts_and_for_every_twentieth_of_a_radian`: the ticks the state gives
are the ticks of `effect.recent`). The strength is 0.5 when it creeps and rises to 1 at the
full `bend_rate`. At 1 rad/s that is a tick every third frame, twenty a second: a creak;
a weld that creeps ticks now and then. The sounds are built from the `thud` synth
([effect.md](effect.md#levels)): `bend_weld` 238 to 285 Hz, 0.05 s, `bend` 455 to 510 Hz,
0.04 s; each 14 to 15 dB(A) under the weakest break at full strength, and told apart from each
other, from the six breaks and from the six hits by their spectrum. No synth kind was
added: `ratchet`, the other candidate, measured too bright for strained metal (centroid 4
to 5.8 kHz whatever its `freq`; a slow, low one, 3 clicks at 20 a second with `freq` 120 Hz,
4 900 Hz; one click at `freq` 100 to 300 Hz, 4 740 to 4 820 Hz; the creaks as shipped: 444
and 778 Hz, `measure_candidates`).

**What was looked at.** A headless engine at the workshop's camera (through gv-mcp, the
scene built with the API): a wooden block made fixed as the post, a `rod_11` welded to its
face, a 40 g weight screwed to the rod's other end (5.41 mN·m at the weld), the weld given
`strength` 1.3 N (the load 76 % of its break torque), a picture at 10, 20, 30, 45 and 60
ticks of the sag, in the tick of the snap and 3, 10 and 24 ticks after it. The rod turns
stiffly about the copper bead, which stays on the seam where the rod's round end meets the
block (close up, five times: the same place at 0, 0.17 and 0.46 rad); one or two dark flakes
of scale leave the bead with every creak and fall under the seam; at 0.46 rad (26°, tick 60)
the sag is plain to see. It snapped in tick 68 (1.13 s): in the picture of that tick the
bead is gone and the rod has just let go; three ticks later yellow-white sparks of
`break_weld` fly from the seam and dark chips sit on the block's face; 24 ticks later the
rod lies on the bench. With `strength` 1.0 N (98 %) it snapped after 34 ticks (0.57 s); with
1.8 N (55 %) it sagged to 23.1° in ten seconds (the statics: 23.7°), still creeping, and
held. It reads as a joint giving way, not as a rod bending: the parts are rigid and the
weld is the hinge ("Known limits"). **A golden picture pins it**
(`golden_a_weld_bent_under_its_load`, tests/joint_look.rs, headless Metal, macOS only): the
same scene with a yield torque of 0.8 of the moment, at rest after its sag (350 ticks,
36.87°, the statics' acos 0.8), cut out of the workshop's camera at 1280 × 720
(`tests/golden/weld_bent_workshop.png`): the block, the bead on the seam, the rod at 37°, the
weight on its screw.

### API

| Method | Params | |
|---|---|---|
| `joint.make` | `strength?` (N, 1e-6..=1e6) or `stress? {break_force?, break_torque?, hold?, effect?, quiet?, yield_torque?, bend_rate?, max_bend?}` | every kind but a rope; `yield_torque` (N·m, 1e-9..=1e6) for a weld, a screw and a bolt only, `bend_rate` (1e-6..=5 rad/s, default 1) and `max_bend` (1e-6..=2π rad) only with it. Checked before anything is made; the reply has `stress` |
| `joint.set` | `joint`, `strength?` \| `stress?`, `reset_peak?`, `bent?` | give a connector limits, change them, or take them away (`stress: null`: it never breaks or bends and its load is not kept). `stress` states every limit: what is left out is not a limit, and `stress: {}` is a **gauge** (load and peak are kept, nothing breaks it). `strength` keeps `hold` and `effect`. The count starts anew, what was read and how far it has bent stay, the bodies are woken. **`bent`** (rad, within a turn either way) puts a weld, a screw or a bolt that has a Stress where it says and turns what hangs on it there, 0 straightens it: under its `max_bend` (the one given in the same call, if any); refused when both of its sides are held, or the turn would push a body into another or tear it open → `{connector, kind, stress}` (`stress` null when taken away) |
| `joint.break` | `joint` | the connector is over its limit as of now: **the next tick** breaks it (the count is state; it breaks asleep too, and with or without limits; `why: "asked"`) → `{connector, kind, over, hold}`. Refused for a rope, a link, and a pin with nothing on it |
| `joint.info`, `joint.list` | | `stress: {break_force, break_torque, hold, effect, load {force, torque}, peak {force, torque}, over, quiet, yield_torque, bend_rate, max_bend, bent, bending, strain}` on a connector that has a Stress (`bending`: it made a step in the last tick; `strain`: how near it is to breaking, below); **the key is left out when it has none** |

```
call joint.make {kind: "weld", a: "3v0", b: "4v0", at: [0.115, 0.10], strength: 0.5}
call joint.make {kind: "hinge", a: "10v0", at: [0.2, 0.1], stress: {break_force: 0.3, hold: 1}}
call joint.set  {joint: "12v0", stress: {break_force: 0.05, break_torque: 0.002, effect: "break_bolt"}}
call joint.set  {joint: "12v0", stress: {}}          # a gauge: read load and peak, never break
call joint.set  {joint: "12v0", reset_peak: true}
call joint.break {joint: "12v0"}                     # gone after the next tick
# a weld that gives at 3 mN·m, at up to 2 rad/s, and snaps when it has sagged 0.3 rad:
call joint.make {kind: "weld", a: "3v0", b: "4v0", at: [0.115, 0.10],
                 stress: {yield_torque: 0.003, bend_rate: 2, max_bend: 0.3}}
call joint.set  {joint: "12v0", bent: 0}             # straighten it
```

- All three mutate and are allowed in scripts and programs, as `joint.make` is. In Luau
  **`break` is a keyword**: `joint.break{...}` does not parse. Write
  `joint["break"]{joint = id}`, or `gv.call("joint.break", {joint = id})` in a script.
- **Inside a tick or between two**, what they write is components: a script's `on_tick` (Tick
  100) that calls `joint.break` sees the connector go in the same tick's `joint.stress`, and
  its `on_joint_broke` at the end of that tick
  (`a_script_breaks_a_connector_from_inside_a_tick`); called between ticks, each method
  leaves a state that a snapshot holds whole (`what_the_methods_write_between_ticks_is_state`
  in tests/joint_stress_rules.rs and, for a yield torque and `bent`, in tests/joint_bend.rs:
  call, snapshot, step, hash; restore, step, the same hash and the same signals).
- **A tool item hands its limits down**: an anchor or a motor item whose kind file states a
  `joint.Stress` gives it to the connector `build.use` makes with it (`stress::hand_down`; the
  limits, `hold`, `effect`, `quiet` and the three bending limits of the file, nothing of what
  the item's own Stress read or bent). No shipped item states one. **A tool's join** makes its
  connector with the `strength` or the `stress` of its row (`makes`, tool.md): the core's torch
  welds at 10 N, the screwdriver screws at 16 N and bolts at 40 N, and those break.

### How near it is to breaking: `strain` and the hint in the world

`stress.strain` (`stress::strain`) is the largest share of a limit the connector has reached:
its load against `break_force` and `break_torque` (a pin's and a hinge's force only, as they
break), and for one that bends `|bent| / max_bend`; 0 without limits, 1 at a limit. The
inspector draws it as the gauge of each row that holds a part (editor.md, "Read-outs"), and
its gauges in full for a selected connector.

**The hint** (`joint/hint.rs`, the Frame system `joint.strain`, order -12, before
`render.extract`): a connector whose strain is at least `HINT_FROM` (0.5), or that is bending
(it made a step in the last tick), is hinted where the camera sees it without being selected, at
its point (a pin's point on its layer, a fastener's `joint_point` on the front one of its two
bodies): a halo that covers what is behind it, 2.5 mm in front of the layer (behind a weld's
bead, which shows on it; a part's face in front hides it, so it glows from the seam), amber at
half a limit turning red at the limit, and an additive glow on the point 4.5 mm in front, both
larger towards the limit (a bending connector at least half way). A hint, not a meter: the
gauge is in the inspector. It is drawn, not kept (two sprites a connector, feeder
`joint.strain`): it writes no state, and without a renderer (nogpu) nothing is computed. It
costs a pass over the connectors that have a Stress in a frame in which something it reads was
written (`hints(world, aspect)`: a strain of a few numbers each; those out of the active
camera's view, with a 5 % margin, are left out), none in a world without limits. A frame in
which nothing was (stasis, nobody editing, the camera still: the write versions of the seven
columns it reads, the camera's view and the aspect are the last frame's) draws the last
frame's hints again without looking (`joint::hint::current`, `HintCache`;
`a_frame_at_rest_draws_the_last_hints_without_looking_again`). Measured
(`perf_read_outs_and_hints_share_of_the_tick`, tests/perf.rs, debug with optimized
dependencies): 0.3 µs per connector with limits, 1.3 µs per hinted one; 63 welds near their
limit, all hinted, 0.081 ms a frame while it runs (0.5 % of a 60 Hz frame; 0.47 % of the
at-rest tick per hinted connector, bounded at 1 %), 0.003 ms a frame at rest in stasis (0.04
of looking anew, bounded at 0.2).

### What the system costs

By the engine's per-system clock in the test profile (the game's own code unoptimized), 500
blocks hanging on 500 welds, the median of 60 frames, the best of three
(`the_stress_system_costs_a_small_part_of_the_tick` prints it and holds the bounds):

| | `joint.stress`, native | in wasm (node) | the bound the test holds |
|---|---|---|---|
| no Stress in the world | 0.0005 ms | 0.0011 ms | 0.02 ms |
| 500 stressed welds awake | 0.088 ms of a tick of 6.6 ms (1.3 %); with bends in series 0.123 ms of 6.4 ms | 0.097 ms of 7.9 ms (1.2 %); 0.136 ms of 7.6 ms | 1.0 ms and 15 % of the tick |
| 500 stressed welds asleep | 0.048 ms of a tick of 4.3 ms; 0.050 ms of 4.3 ms | 0.048 ms of 3.7 ms; 0.053 ms of 3.6 ms | 0.6 ms |

Awake it is 0.18 µs a connector: a lookup of its fastener and of its joint's load, a compare.
(The second numbers of each cell were measured with bends in series, at machine load averages
of 20 to 60. A tick does no more than before for them: the groups of welds that hold the same
two bodies are kept between ticks instead of found from every fastener, and the joints by body
are built only when a joint was written.)
At rest it writes nothing (0 writes of the store in 180 ticks, awake and asleep: an
unchanged load is not written). Asleep it still walks the store to find that each joint was
not solved; skipping the clone of a Stress that will not change took it from 0.068 to
0.048 ms. No budget was set for it; the bounds are ten times the measured values, so that a
loaded machine passes and a system that walks the world for every Stress does not.

**Bending** is paid twice: in `joint.stress`, which steps the rest angles and turns what
hangs on them, and in the physics, which takes the changed joints and poses over. 500 blocks
on 500 welds with the gravity turned sideways, all kept awake, the welds' yield torque twice
their moment (held) or half of it (all 500 bend in every tick, at 0.01 rad/s), measured the
same way (`bending_costs_a_small_part_of_the_tick`):

| | `joint.stress`, native | in wasm (node) | the whole tick, native; wasm | the bound the test holds |
|---|---|---|---|---|
| 500 welds held under their yield torque | 0.12 ms (stage 4: 0.227, 0.230) | 0.13 ms (0.268) | 6.7 ms; 7.5 ms | 1.0 ms |
| 500 welds bending in every tick | 2.42 ms (stage 4: 2.33, 2.27) | 2.79 ms (2.64) | 9.0 ms; 10.3 ms | 12 ms (3.0 until stage 6) and 30 % of the tick; the tick under three times the held one plus 5 ms |

(The first numbers of each pair were measured with bends in series, on a machine at load
averages of 20 to 60, those in brackets at stage 4: held is cheaper now, the joints by body and
the boxes no longer being built every tick; bending costs what it did within what the load
makes of it. A version of bends in series that found the groups of welds from every Stress in
every tick took bending to 2.99 ms in wasm, at the bound; they are kept now.) The bound of
`joint.stress` bending was 3.0 ms until stage 6: `cargo xtask check` failed it at load
averages of 24 to 120 (3.87 and 4.34 ms native, 3.34 ms wasm) with `joint.stress` unchanged
and its share of the tick at 27 % as on a quiet machine, so it is 12 ms now, about five times
the measured values; the share (30 %) is the bound that does not move with the load
(agent-friction #142).
Part C's step cost 0.33 ms for the 500 (a write of the rest angle); a step now also finds
the side that turns, keeps it out of the part it is welded to and out of everything else
(`layers::Boxes`, a grid of the colliders' boxes built once a tick, so each step looks at a
few cells), and writes the poses: 4.2 µs a bending weld, 26 to 27 % of that tick natively
and in wasm, inside the bound but near it. A first version that asked every collider of the world for each step took 7.2 ms.
No budget was set.

**Bends paid by work** (stage 7, part C; `a_bend_paid_by_work_costs_a_small_part_of_the_tick`,
the workshop's settings): 100 brackets pulled up by springs, every weld bending up in every
tick (each step's energy worked out from the springs on its side, `Lift`), with a solid hand
pushing a welded rod up among them (what it touches read once a tick, `layers::touching`):
`joint.stress` 0.94 ms of a tick of 2.19 ms (43 %), against 0.82 ms of 1.71 ms (48 %) for the
same 100 welds bending downhill with nothing pushing them: 1.2 times. The test holds the
share under 70 % and the paid bends under three times the downhill ones. A tick in which no
weld asks to bend reads no hand.

**Bends in series cost what they move, once** (tests/joint_series.rs; "Bends in series"
above). A chain of n blocks on welds that yield at 1e-9 N·m, the gravity turned by π/4, every
weld bending in every tick; `joint.stress` by the per-system clock in the test profile, the
least of three medians of 60 running frames (machine load averages of 20 to 60 while measured):

| Blocks | stage 4 (each side turned in turn) | `joint.stress`, native | a block | in wasm (node) | the tick, native |
|---|---|---|---|---|---|
| 32 | 0.75 ms | 0.17 ms | 5.2 µs | 0.37 ms | 0.80 ms |
| 64 | | 0.34 ms | 5.2 µs | 0.59 ms (0.47 in the test) | 1.5 ms |
| 128 | 10.4 ms | 0.74 ms | 5.8 µs | 1.11 ms | 2.7 ms |
| 256 | 39 ms (of a tick of 42 ms) | 1.50 ms | 5.9 µs | 2.06 ms (1.83 in the test) | 4.9 ms |
| 512 | | 3.02 ms | 5.9 µs | 3.97 ms | 9.8 ms |

Every weld but the last is made in series in every tick (the last turns its block alone; at
512, 510 at least: in tick 121 one weld did not ask to bend, 510 in series and 1 alone of
512 welds, all awake), none one by one. It grows
with the chain: each body is moved once and checked once against the boxes near it. 512 is the
longest power of two the workshop holds as such a chain turns: it hangs along the gravity, at
45°, within two ticks (n welds turning at 1 rad/s each turn its end at n rad/s, as n links of
any chain would), and a part further than 10 m to the side leaves the workshop (`build.prepare`
removes it): 577 blocks at most; a chain of 800 loses its last 208 blocks in its fourth tick
(207 when its bends are made one by one), and more as it comes to 45°. `bends_in_series_cost_what_they_move` (native and wasm)
holds the 256 chain under **8 times** the 64 chain (linear is 4 times, the square 16; measured
4.4 to 4.6 natively, 3.5 to 3.9 in wasm) and under **10 ms**: the least of three medians of 60 frames is what
a quiet frame costs, so a busy machine raises both chains alike, and 8 needs the work a body
costs to double.

**One sagging weld costs its side, not the world.** One rod that sags (0.02 rad/s) over 2 000
bodies at rest (half of them blocks welded in pairs, half loose boxes, asleep), measured the
same way (`one_sagging_weld_reads_its_side_not_the_world`, native and wasm):

| | `joint.stress`, native | in wasm (node) | the bound the test holds |
|---|---|---|---|
| in an empty world | 0.016 ms | 0.040 ms | |
| among 2 000 bodies at rest | 0.035 ms of a tick of 6.7 ms | 0.038 to 0.052 ms | 0.25 ms |
| among 2 000 bodies, with the whole sync and the groups from every fastener of before (today's machine) | 0.51 ms | | |

Before, it was the world's: after the bends the whole physics world was synced (0.26 ms
here) and the groups of welds that hold the same two bodies were found from every fastener
(0.24 ms), in every tick (and at stage 4 the joints by body and the boxes of the whole world
were built again in every tick that bent, on top). Now the bends keep beside the state (`Bender`, a runtime resource,
never saved, built again after a restore): the joints by body and those groups, built again
only when a joint, a fastener or a body's kind was written by anything but a bend (the
store versions; a bend writes the joints it bends, not which bodies they join); the boxes of
the colliders, brought up to date with the bodies that moved since (gv_physics `Moves`: 2 a
tick here, the rod the bend turned and the step then moved); and the physics world takes in
only what the bends wrote (`sync_written`, physics.md "A sync of what was written"), which a
whole sync after the tick confirms (`the_bends_bring_in_what_they_wrote_and_the_physics_world_agrees`).
The test checks the 2 boxes, that the sync is never the whole world's, and the bound. A world
at rest still costs what it did: the groups are not walked in a tick (with 500 stressed welds,
0.123 ms awake and 0.050 ms asleep natively, 0.136 and 0.053 ms in wasm;
`the_stress_system_costs_a_small_part_of_the_tick`), and nothing is written.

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
| a `joint.Stress` written as data (`entity.set`, `entity.patch`, a scene, a kind file, a snapshot) with a limit of 0, negative, under 1e-9, over 1e6 or `1e39`; `hold` 0 or 601; `quiet` or `over` 601; an effect name of 0 or 65 bytes; a load or a peak that is negative or over 1e12; a `bend_rate` under 0 or over 5, a `max_bend` of 0 or over a turn, a `bent` out of a turn; an unknown field | INVALID_PARAMS naming the field and its range, the state as it was (a type that is wrong is serde's message: "expected f32", "expected u16") |
| a `yield_torque` for a hinge, a slide or a spring (`joint.make`, `joint.set`); a `bend_rate` or a `max_bend` without a `yield_torque`; a `yield_torque` of 0, negative, 1e7 or `1e39`; a `bend_rate` of 0, 5.5 or 30; a `max_bend` of 0, negative or 6.3 | INVALID_PARAMS naming the field, with the ranges; nothing is made, nothing changes |
| `joint.set {bent}` on a hinge, a slide or a spring; on a connector without a Stress; with `stress: null`; of 7 or −7; at or past the connector's `max_bend` | BAD_STATE or INVALID_PARAMS with what to do ("give it limits first (strength, or stress {}: its load and peak are then kept and nothing breaks it)"; "pass less than max_bend (0 straightens it), give it a larger max_bend in `stress`, or break it with joint.break"); the state as it was |
| `joint.set` of limits whose `max_bend` is at or under how far the connector has bent already: a `stress {max_bend}` of 1.0 or 1.5 on a weld bent 1.5 rad, or a weld's `strength` (which gives 0.5 rad) | BAD_STATE: "has bent 1.5 rad and the max_bend asked for is 1: it would break", hint: take the bend out in the same call (`bent: 0`), state a larger `max_bend`, or `joint.break`; the state as it was. With `bent: 0` in the same call it is taken. (A Stress written as data with `bent` past its `max_bend` is taken as it is: it breaks at its next step, if a load over its yield torque makes one.) |
| the fastest bend there is (`bend_rate` 5 rad/s, a twelfth of a radian a tick, with a `yield_torque` of 1e-9 N·m) | the beam bends a twelfth of a radian a tick to straight down (π/2 within 1e-5) and no further, and stays a beam: its two weld points meet within 0.1 mm in each of 240 ticks, both rigs. Put near a full turn it stops at one (`bent` = −2π exactly) and bends no further; with `max_bend` 2π it breaks there, `why: "bent"` |
| `joint.set {bent}` on a weld in a closed loop (a bridge of two rods between two posts) | BAD_STATE "both of its sides are held", the state hash as it was; the bridge reads its weight as before (`putting_a_bend_into_a_closed_loop_is_refused`) |
| a `build.BoardPoint` written as data on a part or on the bench (`entity.set`, a scene) | the part is kept: the component is taken off again at the next tick with a warning; a part a weld holds is kept when the weld breaks (it used to be deleted with the board point that was not one; `a_board_point_written_on_a_part_does_not_silently_delete_it`, tests/joint_state.rs) |
| the smallest `max_bend` (1e-6 rad); the slowest rate (1e-6 rad/s) | breaks at its first step; adds up 236 steps of 1.7e-8 rad to 3.9e-6 rad |
| a `joint.Bending` written as data: `still` 31, −1 or 1.5, an unknown field | INVALID_PARAMS, the state as it was |
| a `joint.Bending` on a weld that is not bending; on a connector without a Stress, a part, a fixed body; with no Stress in the world | it counts its 30 ticks and goes (`joint.info` shows `bending: false` from the next tick); the others are taken away by the next tick. Nothing is said or heard |
| `bent` written into a Stress as data (`entity.patch`) | a number in the record: the weld does not move by it (`joint.set {bent}` moves it) |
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
- **Since stage 4's review a bend also moves bodies** (the side that hangs on it, `bend.rs`):
  `Transform2D`s written in `joint.stress`, from the state alone (the joints, the colliders'
  poses, gravity), so it is state as the rest angle is. A long session in which connectors
  break by force, torque, bending, `joint.break` and a hand is the same with and without
  frames, sound and effects, and after a restore at each of its first 125 ticks and a save
  and open (`golden_a_long_session_is_the_same_with_and_without_frames_sound_and_effects`,
  `the_session_is_the_same_after_a_restore_at_every_tick_and_a_save_and_open`,
  tests/joint_state.rs; digest `75c920da9f90739d`, the same natively and in wasm).
- **Everything a connector decides is in `joint.Stress`** (the load as the system keeps it,
  the peak, the count, the quiet ticks left, the joint a hinge's count is of, how far it has
  bent), **in `joint.Bending`** (that it is bending, and for how many ticks it has paused)
  **and in its `physics.Joint`** (the rest angle a bend moved). `joint.stress`
  reads the physics state and those components and writes them; the signals are
  born inside the tick; effects and sounds are derived (the effects table decides the name
  of what is played, never whether or when something breaks). So a break is the same
  natively and in wasm, with and without frames or sound, and **after a restore at any of
  its ticks**: from the tick before a limit is set under the load to five ticks after the
  part is free, a restore from every tick goes on through the same hashes and says the same
  (a weld, a hinge and a `joint.break`; both rigs:
  `a_break_is_the_same_after_a_restore_at_any_of_its_ticks`). **A sag is the same after a
  restore at any of its ticks**: a save after each of the 40 ticks of a sag and the snap that
  ends it, and after each of the 450 ticks of a sag that comes to rest and falls asleep;
  restored from each, the run goes through the same hashes (for 60 ticks from each, to the
  end from the first), says the same (`joint_bent`,
  `joint_broke`) and is heard the same (the creaks and the break of `effect.recent`), both
  rigs (`a_sag_and_its_snap_are_the_same_after_a_restore_at_any_tick`).
- `joint.make {strength | stress}`, `joint.set` and `joint.break` called between two ticks
  write components and nothing else (`what_the_methods_write_between_ticks_is_state`:
  call, snapshot, step, hash; restore, step, the same hash and the same signals). The same
  for what part C added, eight cases in tests/joint_bend.rs: `joint.make` with a yield
  torque and with a weld's `strength`, `joint.set` of a yield torque as the first limits
  and on a weld that holds, `joint.set {bent}` on a straight weld, on a sagging one and
  together with new limits, and `stress: null` on a sagging weld.
- **The golden of part B** (`golden_breaks_of_a_workshop`, tests/joint_stress.rs): a
  workshop where a weld, a screw, a hinge, a spring and a link of a chain break and a second
  weld holds; the state hash after 90 ticks and the digest of the `joint_broke` signals,
  pinned for both rigs and the same natively and in wasm (workshop settings:
  `518dea54eda23151`, signals `66c57748bada25e9`, 8 of them; defaults: `ba162ab7f95a4eb3`,
  `4c2c1302e9f89b6b`, 7). **Part C keeps them** for the workshop whose two welds state their
  limits (`stress {break_force, break_torque}`, the very numbers `strength` gave them in
  part B) and for the signals without the two new keys `why` and `bent`: a weld without a
  yield torque is the weld of part B, to the hash. **As the scene was written, with
  `strength`, its hashes changed on purpose**, because a weld's `strength` now writes a
  yield torque, a rate and a `max_bend` into its Stress, and the signals carry `why` and
  `bent`: workshop settings `3969732169bc1b9a`, signals `6f7d5cb212b40c3b`; defaults
  `8ac67c0d8dcd47f4`, `58395ca271546b8d`. **Stage 4's review changed the defaults' state
  hash on purpose** to `1688fe8d60dc2602` (the dent below now turns the beam with its weld's
  rest angle); the signals are the same. What breaks, when and under what load did not
  change (the signals without the new keys have part B's digest in both rigs). With the
  defaults one more thing is in the new hash: the links that fall off the chain land on the
  beam in tick 46 with 2.4 times its weld's yield torque for one tick, and leave it one
  step (a sixtieth of a radian) down; the test asserts it. Both pairs of constants are
  asserted.
- **A new golden** (`golden_sags_of_a_workshop`, tests/joint_bend.rs): a weld that sags to
  37° and stays, one that sags and snaps at 0.3 rad, a screw that turns in its hole and a
  bolt that holds; the state after 240 ticks and the digest of what was said (`joint_bent`,
  `joint_broke`: 8 signals) and heard (the creaks, with their ticks and strengths): workshop
  settings `0a3d65a7d2d2d781`, `820523dae9dfe847`, 38 creaks; defaults `672ee53e86a0c4b7`,
  `6a53599393b82e6c`, 37 creaks; the same natively and in wasm. **Changed on purpose by
  stage 4's review** (the side turns with the step): workshop settings `2d3a3903cefe8397`,
  `0a6d4cff633331b0`; defaults `ea68c012f5164c28`, `82f6f7386d505b0b`; the same counts.
- **A new golden picture** (`golden_a_weld_bent_under_its_load`, tests/joint_look.rs,
  `tests/golden/weld_bent_workshop.png`): a weld bent under its load at rest at the
  workshop's camera ("What was looked at").
- **Every other golden is unchanged**: a world without a Stress has no `joint.Stress` and
  no `joint.Bending` column and the system returns at once.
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
  and breaks 10 % over, by force and by torque, and the signal carries the load and says
  why; a weld's strength holds without giving from twice the moment over its arm; a weight
  on the beam's end; a screw and a bolt between two
  layers; a hinge by force, keeping its pin; a parked motor holds any torque; the arm of each
  kind; of a chain of 64 welds the links over their limit break, the top one first; only the
  links whose limit is under what hangs on them break; a break is the same after a restore
  at any of its ticks; the golden (part B's, and the one of the scene as written).
- `apps/gravivarg/tests/joint_bend.rs` (21, native and wasm; part C, each with the
  workshop's settings and with the defaults unless it says so): a beam welded at its left
  end sags down (four arrangements); **the analytic gate**: it rests where its moment is its
  yield torque, a yield torque over its moment never moves it, with a `max_bend` under that
  angle it snaps and says why, a sag and its snap are the same after a restore at any tick;
  the golden; a bend stays when the load goes and `joint.set {bent}` takes it out; putting a
  bend somewhere is no blow; `joint_bent` is said once when a bend starts; it creaks when it
  starts and for every 0.05 rad, the same with frames, without and without audio; a slow
  bend does not fall asleep before its end; bending adds no energy; the joint is edited in
  place and the parts still meet at the weld; what `strength` gives a weld and not a screw;
  a break says why, and a bending weld breaks all the same; a blow dents a weld (workshop
  settings); principle 5 for the methods; what they refuse; the ends of the ranges; a
  script on a body hears its weld bend and break; the cost.
- `apps/gravivarg/tests/joint_series.rs` (9, native and wasm; and two `--ignored` that print the
  numbers of "What the system costs"): bends in series cost what they move (64 against 256
  blocks); one sagging weld among 2 000 bodies at rest reads its side, and costs its side
  with a solid hand pressing on something 5 m away too (stage 7's review); a chain on welds that
  yield comes to hang along the gravity (the statics, the same as one by one); bends asked for
  from the bottom up are made in series too; a series that would push into a wall is made one
  by one and stays clear of it, the same after a restore; bends in series are the same after a
  restore; after the bends the physics world agrees with the components (a whole sync changes
  no hash), and after another write the bends' sync is the whole world's.
- `apps/gravivarg/tests/joint_look.rs` (1, headless Metal, macOS only):
  `golden_a_weld_bent_under_its_load`, the picture of a weld bent under its load at rest
  ("What was looked at").
- `apps/gravivarg/tests/joint_loads.rs` (19, native and wasm; stage 4's review, against
  statics computed there, both rigs): every kind reads its statics and breaks between 90 and
  110 %; 200 connectors made every way with limits a tenth over hold; welds that hold one
  body share its load (a beam welded at both ends, two welds, a bridge with `strength`, two
  yielding side by side); a bend turns a part on the edge it presses on; beams sag to their
  statics, a screw turns about its own point; a fast bend comes to rest and adds no energy;
  a weight dropped on a beam, a tower hit by a wheel, a chain pulled; a sag creaks, snaps
  and is heard; a cart hopped keeps its rear wheels; under its yield a weld never moves and
  loaded the other way it bends back; closed loops (a bend reads its load, `joint.set {bent}`
  refused) and a weld between two rods.
- `apps/gravivarg/tests/joint_state.rs` (15, native and wasm; stage 4's review): the long
  session the same with and without frames, sound and effects (golden digest) and after a
  restore at every tick; every new method between ticks is state; a world at rest writes
  nothing; old images refused or read; hostile parameters, data, kind and scene files; a
  board point written on a part; 1 024 breaks in a tick; `connected_set` against the old
  functions on 200 random assemblies (golden digest) and on every scene; the cost.
- `apps/gravivarg/tests/fixing_tools.rs` (4, native and wasm; `fixing_items.rs` until stage
  7, when the screw item went): the screwdriver refuses what `joint.make` refuses (a part on
  the body it turns on, a second fixing where one holds), its screw kept, and makes its screw
  with the bodies in `joint.make`'s order; `build.catalog`'s `max_connectors` names what it
  counts.
- `apps/gravivarg/tests/joint_stress_rules.rs` (18, native and wasm): the table of "No false
  breaks"; a long chain made in one go reads up to twice its load, and how long a chain the
  quiet ticks cover; a weak torch's weld; a hand pulls a part off; a motor against a weld; what `hold`
  does to a blow; a break throws nothing; a connector at rest writes nothing; the most
  overloaded first and loudest; a hinge keeps its pin and its limits; a spring and a slide;
  a rope takes no limits and shows its tension; principle 5 for every method; a Stress out
  of its ranges; what the methods refuse; a script on a body counts `joint_broke`; a script
  breaks a connector from inside a tick; the cost.
- `apps/gravivarg/tests/joint_copy.rs` (1, native and wasm; stage 5): chains of 16, 32 and
  64 welds at rest, captured and spawned beside themselves, read within 2 % of their static
  load from the first tick and break nothing in 600 ticks, both rigs; the same value in the
  made poses breaks ("A copy carries its load").
- `apps/gravivarg/tests/joint_work.rs` (9, native and wasm; stage 7 part C, both rigs): a
  hand that pushes a welded rod up bends it up and its drive pays for the height; a spring
  that pulls a bracket up bends its weld and the energy falls; a motor lifting an arm through
  a weld bends it, and nothing gains more than the motor can give; nothing but a weight
  lifts nothing (the stage-4 pump case over 600 ticks, a welded L thrown spinning) and
  without gravity all is as before (those two and a hand and a spring without gravity end
  with the state hashes stage 4's rule gave them, recorded with it); a bend paid by work
  replays after a restore; at rest it writes nothing; the cost; and from stage 7's review, a
  downhill bend does not stretch a spring for free (a spring along the rod, k 20 and 2 N/m:
  no bend step raises height plus springs, and the weld comes to rest), and no bend lifts
  anything for free in six scenes (a rod on a stop, a closed frame of welds, a chain pushed
  by a hand, an L on a spring, an arm on a motor that flips, two hands against each other:
  the world never gains beyond the outside work more than its rigid control). With
  `a_lift_is_made_only_as_far_as_what_pushes_pays_for_it` in `joint/bend.rs` (the rule on
  numbers worked by hand).
- `apps/gravivarg/tests/stress/mod.rs`: what the stress tests share (the two rigs, the beam,
  the chain and how it is settled, the ear for `joint_broke`).
- `apps/gravivarg/tests/effect_sound.rs`: the break sounds against the hits, the creaks
  against the breaks and the hits (effect.md).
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

## What is left (later stages)

- **Machines** (stage 5) are the `bound` sets: part B built them ([machine.md](machine.md));
  part C moves, copies, deletes and saves them as a whole.
- **Docks** (stage 6, [dock.md](dock.md)): sockets and plugs make `dock` connectors, which
  break by these rules (`break_dock`); `joint.make` goes on refusing them.
- **The editor has no mode for bolts, slides and springs yet** (stage 7 brings the tools):
  until then `joint.make` is the way to make them. The editor selects, describes, moves and
  deletes them like the other fasteners (editor.md).
- A slide's and a spring's parameters (axis, travel, stiffness) cannot be changed after
  making (delete and make again); `joint.set` changes the limits only.

## Known limits

- **A copy's contacts start cold** ("A copy carries its load"): with gv's default settings a
  copy of a loaded machine standing on wheels on a floor breaks welds whose limits are a tenth
  over their rest load, as its original would if its physics world were rebuilt from its
  components; with the workshop's settings it holds. The way out is a gv_physics primitive that
  carries the contacts' warm-start impulses (rapier's contact manifolds) of the original's
  bodies into the copy's after its first narrow phase, which the capture cannot (they are no
  components).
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
  if its limits are within that** ("No false breaks", the second table; a copy of a chain at
  rest is not made in one go and carries its load from its first tick, "A copy carries its
  load"): more than sixteen
  connectors in series with the workshop's settings, more than four with the defaults. The
  quiet ticks do not cover it and nothing else does. Stage 4's review looked for a rule in
  the load itself and found none: the mean of a link's load since it was made (from its
  fifth tick) reaches 1.004, 1.134 and 1.198 of what hangs on it for chains of 16, 32 and 64
  with the workshop's settings and 1.220, 1.245 and 1.268 with the defaults; the mean of any
  30 ticks reaches 1.017 to 1.086, and 1.855 for 64 links with the defaults (a slow swing).
  A load a tenth over is what a real overload of a tenth reads too. Give such a chain limits of more than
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
- **Bends that close a loop, or two that would turn the same piece, are made alone**, at the
  cost of stage 4 (the sum of their sides): a ring of yielding welds costs the square of its
  size in the ticks it bends ("Bends in series").
- **The bends' sync trusts the order of the tick**: `sync_written` brings in the poses the
  bends wrote and checks that nothing else a sync reads was written since the write-back, but
  for `core.Transform2D`, which `build.follow` writes for the marks of the connectors in
  between. A system put between the write-back and `joint.stress` that moved a body would see
  it reach the physics world at the next `physics.sync`, as in a tick without bends.
- **A long chain of yielding welds swings fast**: each weld turns at its `bend_rate`, so the
  end of a chain of n turns n times as fast (a chain of 600 at 1 rad/s hangs along a gravity
  turned by 45° within two ticks), and a part that goes past the workshop's 10 m is removed.
- **`joint.break` on a hinge without limits leaves a gauge on its pin**: the Stress it wrote
  to count the break stays (no limits, `quiet` 0), so `joint.info` goes on showing the load
  of whatever is seated there next. `joint.set {stress: null}` takes it away.
- **A Stress on a rope, a link or something that is no connector is kept and never read**;
  `joint.make` and `joint.set` refuse to write one there, `entity.set` does not.
- **The load is read once a tick** (the mean over the tick's substeps): a blow shorter than a
  tick is what it averages to.
- **The arms `strength` goes by are those of the drawn marks**, not of a material: every
  weld has the arm of a bead across an 11 mm strip, whatever was welded.
- **A weld made with `strength` gives at half its break torque** ("The short form"): a
  scene of part B whose weld carried between half and all of its break torque now sags, and
  from 0.57 of it snaps. State `stress {break_force, break_torque}` for a weld that is to
  hold up to its limit and not bend.
- **The parts are rigid: a bend is a hinge at the connector.** A rod does not bow; it turns
  about its weld. A screw or a bolt with a yield torque turns in its hole the same way;
  only the weld was looked at in pictures.
- **A bend moves a body by putting it there**, with no velocity: a weight on a sagging beam
  does not feel it fall, and what is in the way stops the step (halved four times, then
  not made) rather than being hit.
- **Only the weight, the springs and the hands pay for a bend** ("How it moves"): a step that
  lifts a side, or the part of it past the bottom, is made as far as the springs on the side
  and the solid hands that press on it pay for it. A blow, the side's own swing, a motor
  whose torque reaches the side through the weld or through a part that presses on it, and
  anything else that only touches it pay for nothing: such a load bends the weld downhill
  only, and breaks it over its limits. A motor lifting an arm through a weld bends it (the
  arm sags as it rises); a motor-driven cam pushing a welded bracket up does not bend it up.
  The way to more is another sustained push the rule can read as it reads a hand's (a
  motor's torque limit at its pin, the lever to the point it presses at).
- **A bend turns one side about the connector's point**: a load whose real motion is
  elsewhere (a motor pressing an arm down onto a floor: the arm would pivot on the floor
  while its welded end goes down) asks for a turn of the side that lifts it, which nothing
  pays for, and the weld holds until it breaks.
- **A hand's push is taken as constant over a step**, at the point it presses at (the one
  that goes least far, for a hand that presses at several), within 2 mm (`PRESS_GAP`), and
  pays for one bend a tick. The hand follows the side with its drive; at its cursor it
  pushes nothing, and one held back by something else in its way pays for the side's going
  no further than the 2 mm it may be away (a step or two: at most its 5 N over 2 mm, 0.01 J).
- **A side something pushes besides its weight is bent alone**: a series with a body pushed
  by a spring or a hand is made one by one ("Bends in series").
- **A part rolling on the edge it presses on** goes deeper than `CLEAR` by the rounding a
  step may add (0.1 µm): a `rod_11` rolling on its post for 400 ticks ends 3.5 µm past it.
  The faceted round end of a rod rolls from 37.8°, not from the 25° a true circle would.
- **A connector in a closed loop does not bend** (both sides held): a frame of welds that
  yield holds rigid until a limit breaks one of them; then the rest may bend.
- **A sag approaches its end and takes long to reach it.** Near the end the rate is
  `bend_rate` × tan(angle) × what is left, a time constant of 1 / (`bend_rate` × tan(angle)):
  0.6 s for a weld that rests at 60° at 1 rad/s (measured: 0.017° short after 5 s, asleep
  after 8.3 s), 4 s for one that rests at 14° (a yield torque of 0.97 of its moment; measured:
  2.1° short after 10 s, 0.19° after 20 s, 0.001° after 40 s, asleep after 50 s). Until it
  rests it keeps its island awake. At small rates it is longer in proportion.
- **A blow dents** by up to `bend_rate` / 60 rad for each tick it is over the yield torque:
  there is no `hold` for bending. With the defaults' four solver iterations a blow that an
  earlier pass absorbed is not read (physics.md, "Several solver iterations"): an impulse
  given between two ticks dents nothing there, a body that lands does.
- **`bend_rate` ends at 5 rad/s** (`MAX_BEND_RATE`, a twelfth of a radian a tick). Faster, a
  step moves a weight on the beam further than its weld's give follows in a tick, and the
  energy rises ("How fast it may bend": 3.1e-6 of it at 7 rad/s, 3.6e-4 at 30, which was the
  most before stage 4's review).
- **`joint_bent` is said once for a bend, where a bend ends after half a second without a
  step** (30 solved ticks), not after one tick without one ("Said"). A weld that is hit
  twice within half a second says it once.
- **A bend is told to the two bodies, not to the connector**, as a break is.
