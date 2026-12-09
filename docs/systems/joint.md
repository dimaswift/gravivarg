# Joint: one vocabulary of connectors, one connectivity rule (apps/gravivarg)

## Purpose

Everything that holds two bodies together in the workshop is a **connector** of one of nine
kinds, made by one method (`joint.make`), read by one method (`joint.info`), and followed by
one function when something asks "what is joined to this?" (`build::connected_set`, read
through `joint.connected`). This is stage 4 of [ADR 0009](../adr/0009-core-entities.md) (§3),
part A. Nothing breaks yet: stress, breaking and bending are the next parts (below, "What is
left").

- `apps/gravivarg/src/joint.rs`: the `joint` plugin: the API group `joint`. It has no
  components and no systems of its own.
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
| `bolt` | as a screw, with a hexagonal head (a different strength comes with stress) | the joint, `build.Fastener {kind: bolt}` | fixed | `joint.make` |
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
`build.delete`.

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
| `joint.info {joint}` | `{connector, kind, joint, physics, a, b, pos, layers: [a's, b's], load: {force: [x, y], magnitude, torque, solved}}` |
| `joint.list {entity?}` | `{connectors: [{connector, kind, a, b, pos}], count, max}`: every connector, or those on one body; pins first, then fasteners, then ropes, each by entity (the order does not change when another connector is deleted); links are not listed |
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

Stiffness 1e6 N/m with damping 1e4 N·s/m (the largest taken) on a 6 g block stays finite and
inside the workshop over 120 ticks.

## Determinism

- `joint.make` writes components only; made between two ticks it is state and nothing else:
  for each of the seven kinds, the world goes on to the same hash from a snapshot taken right
  after the call, from a slot, and in a fresh engine
  (`a_connector_made_between_ticks_is_state_and_nothing_else`; ADR 0009 principle 5).
  `joint.info`, `joint.list` and `joint.connected` change nothing.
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

- **Stress and breaking**: `joint.Stress` on the connector, the `joint.stress` system,
  `joint.make {strength}`, `joint.set`, `joint.break`, the `joint_broke` event; then bending.
  Until then no connector breaks, and `joint.info` has no `peak` or limits.
- **Machines** (stage 5) are the `bound` sets.
- **Docks** (stage 6): sockets and plugs make `dock` connectors; `joint.make` will go on
  refusing them.
- **The editor has no mode for bolts, slides and springs yet** (stage 7 brings the tools):
  until then `joint.make` is the way to make them. The editor selects, describes, moves and
  deletes them like the other fasteners (editor.md).
- A slide's and a spring's parameters cannot be changed after making (delete and make again);
  `joint.set` will.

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
