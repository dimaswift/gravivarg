# Tools: a body that works at its tip (apps/gravivarg, `tool` plugin)

## Purpose

A **tool** is a body a hand holds that does work at its tip while the player holds `work`
(F): an electrode holder that burns a rod into a weld, a screwdriver that drives a screw or a
bolt and a nut through two stacked parts and takes them out again, a cutter, a glue gun, a
probe that hands the work to its own script. ADR 0009 §6 is the design; this is the reference.

- **Tools are data.** What a tool does is a row of a package's `tables/tools.json`, its def;
  the body that is the tool is a kind file with a `tool.Tool {def}` component. No Rust names a
  tool or a consumable: there is no torch, rod or screwdriver in the code, only the six verbs
  below.
- Whatever a tool does goes through a callable method: a join through `joint.make`, an unjoin,
  a load and a destroy through `build.delete`, a spawn through `build.spawn`, each with that
  method's checks (a refusal is the tool's note).
- Everything a tool is lives in components and a resource (`tool.Kit`): the same natively and
  in wasm, with and without frames, after a restore at any tick and through a project's save
  and open.

`apps/gravivarg/src/tool.rs` (the kit, the components, the work, what a tool shows),
`tool/verb.rs` (the verbs and their rules), `tool/api.rs` (the `tool.*` methods).

## Quick start (what an agent sends)

```
call tool.kit                                  # the tools of this world: tip, reach, holds, verbs
call build.spawn {kind: "torch", pos: [sx, sy + 0.055], layer: 1, rot: -1.5708}   # pointing down: its tip (55 mm out) at the seam [sx, sy]
call tool.load {tool: "60v0", kind: "weld_rod", count: 1}
call tool.use {tool: "60v0"}                   # work it at its tip, as a hand holding F would
step {ticks: 45}
call tool.info {tool: "60v0"}                  # verb, target, progress, note (why not), loaded
```

`tool.use` works a tool **where it is**, and a tool no hand holds is **held still there**
while it works (`tool.Steady`: its body is `kinematic_position` until the work ends, then
dynamic again), so it works in the workshop's gravity and does not fall off the seam; a hand
cannot take it until then. A player takes the tool with a solid hand (`hand.grab`: it is put in
the hand by its grip), carries its tip where the work is and holds F (`hand.work {on: true}`);
the status line says what the tool in the player's hand says when it refuses ("torch: no weld
rod loaded": `editor.state`'s `tool_note`).

## Components and the kit

| Name | On | Fields |
|---|---|---|
| `tool.Tool` | the tool's body (its kind file) | `def` (a name of the kit), `loaded {kind: n}`, `progress` (ticks of work on the target), `target {verb, bodies}?`, `working`, `note` (why the last tick of work did nothing; "" when it did something), `left` (ticks `tool.use` still asks for; 0: a hand drives it), `on` (`tool.use {on}`'s body) |
| `tool.Spent` | a connector a tool's join made | `uses {kind: n}`: what the join used up; `unjoin {returns: loaded}` gives exactly that back |
| `tool.Shown` | an entity of its own (a pose and a `render.Visual`, no body) | `tool`, `kind`: a loaded consumable drawn on its tool, made, moved and removed by `tool.follow` |
| `tool.Steady` | a tool `tool.use` holds still | `{}`: its body was dynamic and is `kinematic_position` while `tool.use` works it, no hand holding it; when the work ends (done, its ticks out, or `working` written false) the body is dynamic again and the component goes |
| `tool.Kit` (resource) | the world | `tools {name: ToolDef}`: the tools of this world |

`ToolDef` (a row of the table, `tool.kit` shows them):

| Field | | |
|---|---|---|
| `doc` | "" | for people, 512 bytes at most |
| `tip` | required | where it works, [x, y] m in its body's frame (within 0.5 m of its origin) |
| `reach` | required | how far from the tip it finds what it works on, 0.0005..=0.05 m (a stacked join looks within 3.5 mm at most) |
| `grip` | `{at: [0, 0], angle: 0}` | a grab puts `at` (m, the tool's frame) on the hand, the tool turned `angle` (rad) from the hand |
| `holds` | {} | consumable part kinds it holds, each with how many at most (1..=999), 16 kinds at most |
| `verbs` | required | what it does, in order (16 at most): the verbs below (a `load` may say where it takes from: `at`, within 0.5 m of the origin) |
| `shows` | {} | how a loaded consumable is drawn on it, by kind it holds: `{mesh, material, at, angle}` |

**The kit is state, the table is not.** A world gets the packages' tools with its first
tool: a world whose kit is empty and that holds a tool gets them at once when the tool is
spawned (`build.spawn`, a scene's kit, the Parts panel), else before its next tick (the `tool`
prefetcher: a tool made by `entity.spawn` or a script), and keeps them: a save keeps its kit,
a `world.set_resource {name: "tool.Kit"}` changes this world's tools only, `project.new`
empties the kit again (the next tool brings the packages' one). `tool.kit` shows a world
without a kit the packages' tools it would take (`taken: false`). Every write of the kit is checked whole (a table file, a
`world.set_resource`, a save): a bad def is refused with the field that is wrong.

**The kit is left out of images while it is empty** (`Resource::SPARSE`, docs/ARCHITECTURE.md
§8), and a world gets the packages' kit only with its first tool: a world that holds no tool
hashes as it did before there were tools, although the core package ships two. The start
scene holds both on its shelf, so its kit is in its hash (engine.md, "the game hash").
Restored from an image without a kit, a world that holds a tool gets the packages' one again.

## The table: `tables/tools.json`

```json
{
  "doc": "For people.",
  "tools": {
    "electrode_holder": {
      "doc": "Load a rod, weld two weldable parts that touch",
      "tip": [0.02, 0.0],
      "reach": 0.006,
      "grip": {"at": [-0.01, 0.0], "angle": 0.0},
      "holds": {"weld_rod": 3},
      "shows": {"weld_rod": {"mesh": "builtin:/prim/box?w=0.012&h=0.0015&d=0.0015", "material": "pm/steel_brushed", "at": [0.012, 0.0]}},
      "verbs": [
        {"load": {"kinds": ["weld_rod"]}},
        {"join": {"targets": "touching", "uses": {"weld_rod": 1}, "makes": {"kind": "weld", "strength": 5.0}, "ticks": 30, "needs": "weldable", "effect": "arc"}}
      ]
    }
  }
}
```

- Packages are read in mount order; a row **adds or replaces a tool by name** (a mod's
  `electrode_holder` replaces the base game's). `tool.kit` lists which file each tool came
  from (`files`) and what the packages give (`packaged`).
- A file is read whole: **a bad row leaves its whole file out**, with the row and the reason
  (`tool.kit`'s `skipped`, and one warning in the log), as materials and effects tables are.
- A bundle's table is left out (a bundle adds no tools: what a tool does is a package's to
  say; a world's kit is its own).
- The `tool` loading gate is closed until the tables were read, so no tick runs with a world
  that should have tools and has none.

## The core kit: the torch and the screwdriver

The core package ships two tools, `packages/core/tables/tools.json`, each with a kind file of
its body and kind files of what it uses up. They are the worked examples of everything above:
no Rust names either of them, a weld rod, a screw, a bolt or a nut.

| Kind file | Key | What | Mass |
|---|---|---|---|
| `torch` | n | the welding torch: a 50 mm electrode holder (POM, red), `tool.Tool {def: "torch"}` and an `effect.Stream` of `arc` at its tip, off | 5.5 g |
| `weld_rod` | w | a 30 mm steel rod in its flux: what the torch burns | 1.7 g |
| `screwdriver` | s | a 45 mm screwdriver (POM, yellow), `tool.Tool {def: "screwdriver"}` | 6.0 g |
| `screw` | 0 | an 8 mm steel screw | 0.44 g |
| `bolt` | o | a 10 mm steel bolt | 0.99 g |
| `nut` | u | a nut, 6 mm across, steel | 0.37 g |

The consumables are ordinary parts (`build.Part`, a body of steel, a box room): they lie on a
shelf, fall, are carried, and are spawned with their key at the hand or from the Parts panel.
The tools are not buildable (below, "What a tool is not"); neither tool is a machine.

**The torch** (`tip` 55 mm from its middle, the far end of a clamped rod, 30 mm past its jaw;
`reach` 5 mm; held 13 mm in front of its back end, `grip.at` [-0.012, 0]):

```json
"holds": {"weld_rod": 1},
"shows": {"weld_rod": {"mesh": "builtin:/prim/box?w=0.03&h=0.003&d=0.003&bevel=0.0008", "material": "pm/steel_cast?tint=#b5aa92", "at": [0.04, 0.0]}},
"verbs": [
  {"load": {"kinds": ["weld_rod"], "at": [0.025, 0.0]}},
  {"join": {"targets": "touching", "uses": {"weld_rod": 1}, "makes": {"kind": "weld", "strength": 10.0}, "ticks": 40, "needs": "weldable", "effect": "arc"}}
]
```

- F pressed with the **jaw** (the front end of its body, `at` [0.025, 0]; in the world,
  `tool.info`'s `load_at.weld_rod`) at a weld rod clamps it there (`load`), where it is drawn
  (`tool.Shown`), sticking out 30 mm to the tip; one rod at a time, one rod a weld. The tip put
  on a loose rod takes nothing ("no weld rod loaded": the jaw is 30 mm behind it). A rod welded into something (or on a pin, or in a hand) is not
  taken: "the weld rod at the tip is joined to something: the tool takes a loose one".
- F held with the tip at the seam of two parts that touch on the torch's layer: the arc burns
  (its stream on: a glow held at the tip, a puff of smoke and sparks at 60 emissions a second)
  and at the 40th tick `joint.make {kind: weld, strength: 10}` welds them; the rod is burnt
  (`tool.Spent {uses: {weld_rod: 1}}` on the weld), the arc goes out. The weld has the
  `joint.Stress` that strength gives (joint.md, "Strength"): `break_force` 10 N, `max_bend`
  0.5 rad; it sags under a load and snaps when it is over.
- Only weldable parts weld (`needs: weldable`: steel and iron; not wood, brass or copper, nor
  the POM gears): a seam of wood is refused with a note (`the parts are not weldable`), the rod
  kept. An empty jaw says `no weld rod loaded`. One hand is enough: the other may hold a part
  to the seam.
- The torch is held by its back end and is turned to point down (`hand.turn`: a quarter turn
  is six steps) to reach a seam from above.

**The screwdriver** (`tip` 30 mm from its middle, 7.5 mm past the end of its blade; `reach`
4 mm; held 12.5 mm in front of its back end, `grip.at` [-0.01, 0]):

```json
"holds": {"screw": 4, "bolt": 2, "nut": 2},
"verbs": [
  {"load": {"kinds": ["screw", "bolt", "nut"]}},
  {"unjoin": {"kinds": ["screw", "bolt"], "ticks": 20, "returns": "loaded", "effect": "screw_drive"}},
  {"join": {"targets": "stacked", "uses": {"bolt": 1, "nut": 1}, "makes": {"kind": "bolt", "strength": 40.0}, "ticks": 40, "effect": "screw_drive"}},
  {"join": {"targets": "stacked", "uses": {"screw": 1}, "makes": {"kind": "screw", "strength": 16.0}, "ticks": 30, "effect": "screw_drive"}}
]
```

- While it drives or takes out a screw or a bolt it is heard and seen: the `screw_drive`
  effect (effect.md) on its tip, a dry ratchet tick held as a loop and a fleck of steel now and
  then (20 emissions a second).

- F pressed at a screw, a bolt or a nut loads it (4 screws, 2 bolts, 2 nuts at most); what it
  holds is drawn at its tip, the bolt before the screw.
- F held over two parts stacked on the two layers behind it (or in front: joint.md's
  `stacked`): with a bolt and a nut loaded, a bolt in 40 ticks (strength 40 N), else a screw in
  30 (16 N). The verbs are first-that-applies, so a loaded bolt and nut are always used first.
- F held at a screw or a bolt (one a tool made) takes it out in 20 ticks: what its
  `tool.Spent` says comes back into the screwdriver (a bolt gives back its bolt and its nut).
  A screw made otherwise (`joint.make`, `build.fix`) comes out and gives nothing back. A full
  screwdriver cannot take one out: "no room in the tool for 1 screw" (it does not drive a
  second screw where one holds the two parts: "the two parts are already fixed together
  here").
- A bolt holds more than a screw: its strength is 2.5 times a screw's and its arm (the torque
  it takes, joint.md) is longer, so a rod hung from one lets go at about three times the load
  (`a_bolt_and_a_nut_hold_more_than_a_screw`: a rod_7 hung by its first hole from a screw
  lets go when its last hole, 61 mm out, is pulled with 0.735 N; from a bolt and a nut, with
  2.230 N: 3.0 times. Each is its break torque, strength x arm, over the lever, within 0.1 N).

**The starter kit**: the workshop's start scene has a fixed shelf on layer 0 above the bench
(its top at 95 mm, from x 40 to 250 mm) with the torch, the screwdriver, three weld rods, four
screws, two bolts and two nuts on it (`build.Kit` placeholders, made into parts in stasis).
The `welder` and `screw` items of earlier builds are retired: a scene or a project that names
a `welder` loads with a warning (the catalog's unknown kind) and the rest of it; a `screw` is
the consumable.

## Verbs

Each tick of work, the **first verb of the def that applies** at the tip runs: the screwdriver
above takes a screw lying at its tip (`load`) before it drives one, takes out a screw at its
tip (`unjoin`) before it drives another, and drives a bolt and a nut (stronger) before a
screw. A verb's `ticks` of work on one target do it; another target (or another verb) starts
the work again. Verbs are stored as self-describing JSON (an array in JSON images, its text in
binary ones) and checked on every write, so a new verb changes no layout fingerprint and
refuses no save.

| Verb | Fields (default) | Applies when | Does |
|---|---|---|---|
| `load` | `kinds`, `at?` (the tip), `ticks` 1, `effect?` | a dynamic part of one of `kinds`, joined to nothing (no fastener, pin or hand's grip), is within reach of `at` (the point of the tool it takes from, [x, y] m in its frame: a torch's jaw) on the tool's layer, and the tool has room for it | removes the part (`build.delete`), one more of its kind in the tool |
| `join` | `targets`: `touching` \| `stacked`, `uses {kind: n}` {}, `makes {kind, strength? \| stress?}`, `ticks` 1, `needs?` (a material tag), `effect?` | `touching`: two parts within reach on the tool's layer (one can move); `stacked`: a part on each of the two layers behind the tool (else in front of it) under the tip (within 3.5 mm; one can move); both of `needs` (e.g. "weldable"); no fixing holds the two within 7 mm of the tip already (`joint.make` would refuse it); the tool holds what it `uses` | `joint.make {kind, a, b, at: tip, strength \| stress}`; uses up `uses`, puts `tool.Spent {uses}` on the connector. Touching parts are welded (`weld`), stacked ones screwed or bolted (`screw`, `bolt`); `strength` / `stress` are joint.make's, checked when the def is written |
| `unjoin` | `kinds` (weld, screw, bolt, slide, spring), `ticks` 1, `returns`: `loaded` \| `nothing` (nothing), `effect?` | a connector of one of `kinds` within reach of the tip, on the tool's layer or within two of it; with `returns: loaded`, room in the tool for what its `tool.Spent` says | `build.delete` of the connector; `loaded`: what a tool's join used comes back into the tool (a connector made otherwise gives nothing back) |
| `spawn` | `kind`, `uses` {}, `ticks` 1, `effect?` | the catalog has `kind`; the tool holds what it `uses` | `build.spawn {kind, pos: tip, layer, rot: the tool's}`; uses up `uses` |
| `destroy` | `kinds`, `ticks` 1, `effect?` | a part of one of `kinds` within reach of the tip on the tool's layer | `build.delete` of it |
| `signal` | `name`, `ticks` 1, `effect?` | always (its targets are the parts within reach, 8 at most) | hands the work to the tool's script: `tool_work` every tick of work, `tool_done` after `ticks` |

`effect`: an `effect.Stream` of that effect on the tool, at its tip (a load's `at`), pointing
along it, on in the ticks the verb is worked and off when the work stops (a tool that has none gets one;
docs/systems/effect.md). `ticks` 1..=600 (60 a second). Names (kinds, tags, effects, signals)
are lower-case names of 64 bytes at most; a verb names 16 kinds at most, uses 99 of one at
most.

**Notes** (why a tick of work did nothing): the verb that got furthest says it (a tie goes to
the first): what is in the way when everything is there, then what is missing when part of it
is there, else "nothing at the tip".

| Note | |
|---|---|
| `nothing at the tip` | no verb found anything to work on |
| `nothing at the tip on layer 3: there are parts under it on layer 2 (hop back: Q)` | nothing on the tool's layer, but parts under the tip one layer behind (or in front: `hop forward: E`): the hand is on the wrong layer |
| `the weld rod at the tip is joined to something: the tool takes a loose one` | load: the only part of its kinds at the tip is welded, screwed, on a pin or in a hand |
| `the two parts are already fixed together here` | join: a fixing holds the two within 7 mm of the tip and the tool has what the join uses (an empty torch at its own weld says `no weld rod loaded`; a full screwdriver at its own screw says `no room in the tool for 1 screw` first) |
| `only one part at the tip: a join holds two that touch` | touching join, one part |
| `only one part under the tip: a join holds two stacked` | stacked join, a part on one layer only |
| `neither part can move` | two fixed parts (the bench and a fixed part) |
| `the parts are not weldable` | `needs` a tag a part's material does not have |
| `no weld rod loaded`, `2 test bolt needed, 1 loaded` | what a join or spawn uses is not in the tool (kinds as people read them: `_` is a space) |
| `the tool is full: it holds 3 weld rod` | load, no room |
| `no room in the tool for 1 test bolt` | unjoin `returns: loaded`, no room for what comes back |
| `there is no part kind 'x' to make` | spawn of a kind the catalog does not have |
| `12v0 is not at the tip` | `tool.use {on}` names a body the verb does not find |
| the method's own (`no room for a test_pellet at [0.3, 0.3] on layer 1`) | the method a verb goes through refused it (the progress starts again) |
| `this tool has no verbs`, `unknown tool 'x': tool.kit lists the tools`, `the tool is on no layer: it works on its own` | the work stops |

## The work: `tool.work` (Tick 202)

After `hand.update` (200) set what is worked, before docks, power and physics, every tool that
is worked does a tick of work, in entity order:

1. A hand's work (`left` 0) whose hand no longer holds the tool stops: dropped, the progress
   is lost. Two hands may hold one tool: the work goes on while one of them holds `work`.
2. Each verb in order is asked what it would work on; the first that applies is the verb.
   None: the progress is lost, the effect off, the note says why (`tool_refused` when the
   note changes), and the work goes on (a hand that holds F over nothing keeps trying).
3. A target other than the last starts the work again (`tool_started` at progress 1); the
   progress grows by one; the verb's effect is on; a signal verb says `tool_work`.
4. At the verb's `ticks` it is done through its method: `tool_done`, and **the work ends**
   (`working` false, progress 0): one weld per press. A refusal of the method is the note and
   the progress starts again.
5. `tool.use`'s ticks count down; at 0 the work ends. A tool `tool.use` held still is let go
   whenever its work ends (`tool.Steady` goes, the body is dynamic again).

The tool's own state is written only when it changes; a world whose tools are not worked
skips the system at once.

## The hand's work

- **F**: pressed it is `use` (as before), held it is `work` (`hand::WORK_KEY`; the device
  binder sends `work` down on the press and up on the release).
- **The press starts the work afresh** on the tool the hand holds (progress 0); while `work` is
  held the tool works; **releasing F loses the progress** (unless another hand that holds the
  tool holds `work`), and so does a tool dropped while it works. A verb done ends the work:
  press again for the next.
- **The status line** says what the tool in the local player's hand says (`editor.state`'s
  `tool_note`: "torch: no weld rod loaded", in the warning colour), so a refused tool and a
  tool held over nothing do not look the same.
- A hand holding a tool ignores `use`; a hand holding anything else (or nothing) ignores
  `work`.
- **A grab takes a tool by its grip**: the tool is put so that its grip point is on the hand,
  turned by the grip's angle, so the tip is where the player expects. Where that pose is taken
  by something other than the hand, the hand holds the tool where it touched it.
- Agents: `hand.work {player, on}` holds and releases `work` (queued input, as every `hand.*`:
  it takes effect at the next tick, so `tool.info` says `working: false` until a tick has run;
  a `gv.step_until` waiting for the work to end must step one tick first, agent.md "Building
  the five use cases").

## What a tool is not

A tool and what it shows are not buildable: `joint.make` refuses them (with a hint that names
`tool.Tool` and `tool.use`), `build.fix` and the rest pass them by, and a tool's verbs never
take a tool, a pin, a connector or the board as a part.

A tool is not the editor's **edit mode** either: Select, Axle, Motor, Fix, Bolt, Slide,
Spring and Rope (`editor.mode`, editor.md) are what a click does in stasis, and make what they
make at once through the same `joint.make`.

## API

| Method | Flags | Params | |
|---|---|---|---|
| `tool.use` | mutates | `tool`, `on?`, `ticks?` (1..=600; default the def's longest verb) | work the tool at its tip, as a hand holding F would; only on what includes `on`; a dynamic tool no hand holds is held still where it is until the work ends (`tool.Steady`). Writes the tool's state at once (principle 5: a snapshot right after holds it); the next tick works it; it stops sooner when a verb is done. Refused (BAD_STATE) for a body without `tool.Tool`, a def the kit does not have (`similar`, `defs`), a def without verbs → `{tool, def, ticks, on, note}` |
| `tool.load` | mutates | `tool`, `kind`, `count?` (1..=999, 1) | put consumables in without bodies, up to what it holds (a scene's or an agent's set-up); a kind it does not hold is INVALID_PARAMS (`holds`, `similar`), no room is BAD_STATE (`loaded`, `holds`) → `{tool, kind, loaded, holds}` |
| `tool.info` | | `tool` | `{tool, def, known, loaded, holds, load_at, working, progress, verb, ticks, target, left, on, note, tip, layer, holder, verbs}`: `load_at` is where it takes each kind a `load` verb takes, world [x, y] m (a torch's jaw; the tip when the verb gives no `at`) |
| `tool.list` | | `working?`, `limit?` (256, 1..=2048) | `{tools: [as tool.info], count}` |
| `tool.kit` | | | `{tools: this world's kit (or, without one, the packages'), taken: whether this world has its kit, packaged: the packages' names, files {tool: file}, skipped [{file, reason}]}` |
| `hand.work` | host, mutates, no_rollback | `player?`, `on` (true) | hold / release `work` |

The inspector shows `tool.info` for a selected tool (its verbs, a bar per consumable it holds
against what it can hold, a bar of its work while it works, its `note` in the warning colour)
and what a connector it made spent (`tool.Spent`); the note of the tool in the local player's
hand is also written by the hand (the `hand` panel) and on the status line (editor.md,
"Read-outs").

## Signals

To the tool: its own script hears them (`on_<name>(self, data)`), and through the relay
([machine.md](machine.md#signals)) its machine's scripts.

| Signal | When | Data |
|---|---|---|
| `tool_started` | the first tick of work on a target | `{verb, targets, ticks}` |
| `tool_work` | every tick of a `signal` verb's work | `{name, tip, layer, targets, loaded, holder, progress, ticks}` |
| `tool_done` | a verb done | `load {verb, loaded, count, from}`, `join {verb, made, kind, bodies, used}`, `unjoin {verb, removed, kind, returned}`, `spawn {verb, made, kind, used}`, `destroy {verb, removed, kind}`, `signal {verb, name}` |
| `tool_refused` | the note changed to a refusal | `{note, tip, layer}` |

## Systems

| Stage, order | System | |
|---|---|---|
| Tick 202 | `tool.work` | the work above |
| Tick 521 | `tool.follow` | after `build.follow` (520): a `tool.Shown` for each kind a tool holds and `shows`, at the tool's pose, drawn `look.at` / `look.angle` on it, 2 mm in front of its layer; one whose tool is gone or no longer holds that kind goes. Writes only what changes; returns at once without tools and shown entities |
| between ticks | prefetcher `tool`, loading gate `tool` | the packages' tables read (again when a package changes) and given to a world with an empty kit; the gate closed until they were read |

## State and determinism

- All state is `tool.Tool`, `tool.Spent`, `tool.Shown`, `tool.Steady` and `tool.Kit`. Which
  hand holds a tool is read from `hand.Hand` each tick; the packages' table is runtime (what a
  world without a kit gets), never state; so are the boxes the work finds the parts at a tip
  with (`Near`: brought up to date with the bodies that moved, `gv_physics::Moves`, and built
  again after a restore).
- Principle 5 (`tool_methods_between_ticks_restore_to_the_same_hashes`): `tool.use` on every
  test tool, `tool.load`, `hand.work` and `hand.grab` of a tool, called between ticks; a
  snapshot (for the queued `hand.*` input, after the tick that applies it), 40 ticks; restored,
  the same hash and the same signals.
- The session (`tool_state.rs`): a hand works a welder, lets go early, works it through; a
  driver screws and unscrews; the wand, the maker (spawn, destroy), the cutter and a load;
  the welder held again at its own weld (refused before it starts: "the two parts are already
  fixed together here") and dropped. The same hashes and signals with frames, after a restore
  at every one of its 140 ticks, and through `project.save` / `project.open` every 10th tick;
  its last hash is the same natively and in wasm (`e2e073bc3aaddc38`: the core package's
  tools are in that world's kit too).
- The start scene's kit at rest (`hand_tools.rs`, `the_starter_kit_at_rest_writes_nothing`):
  once the tools and consumables sleep on the shelf, 600 ticks write no `tool.Tool`,
  `tool.Shown`, `tool.Spent`, `tool.Kit`, `effect.Stream` or fastener.
- At rest (`tools_at_rest_write_nothing`): 21 tools asleep on a floor, four with rods drawn
  on them, one weld a tool made: 600 ticks write no `tool.Tool`, `tool.Shown`, `tool.Spent`,
  `tool.Kit`, `effect.Stream`, `render.Visual`, fastener or joint, and say nothing; the same
  after a restore.

## Hostile input

Every def is checked on every write (names, ranges, a tip and a grip within 0.5 m, a reach
within 0.5..50 mm, finite numbers, what a verb uses or loads is held, a join's kind for its
targets, its limits as `joint.make` checks them, 256 tools, 16 verbs, 16 kinds); a bad
`tool.Tool` (a def that is no name, 999 of a kind at most, progress and `left` 600 at most, 8
target bodies, a note of 256 bytes) is refused on write and in a snapshot. A tool whose def
the kit does not have does nothing and says so; a target left behind by data is tidied once.
Nothing an agent sends makes a tool panic.

## Cost

By the per-system clock, the test profile (gravivarg at opt-level 0), lowest of three runs of
60 frames (`what_tools_cost_a_tick`), native (December 2026) / wasm under node (the last
measurement):

| World | `tool.work` | `tool.follow` |
|---|---|---|
| no tool (100 blocks) | 0.0001 / 0.0004 ms | 0.0002 / 0.0006 ms |
| ten players, each holding a driver over two stacked plates with F held, pressed again whenever a verb ends: a screw driven in (20 ticks) and taken out (10), in every tick of every tool | 0.18 / 0.43 ms | 0.005 / 0.007 ms |

The second is 42 % of that small world's tick natively (0.46 ms; 0.79 ms in wasm): each
worked tool asks each of its verbs for its targets every tick (circle queries at the tip),
about 18 µs a tool at opt-level 0. The test asserts about ten times the larger number (4.5 ms, 0.1 ms; the clock's
floor, 0.01 ms, with no tool) and that the work was done: 11 or 12 verbs done by each tool in
the 179 or 180 ticks measured, none refused. A tool that is not worked costs nothing.

A worked tool costs what is near its tip, not the world: the screwdriver
of the core kit worked by `tool.use` over nothing it can work, natively, December 2026
(`a_worked_tool_costs_what_is_at_its_tip_not_the_world`, tests/tool_kit_state.rs):

| `tool.work` | among no bodies | among 1 000 resting blocks |
|---|---|---|
| one screwdriver | 0.016 ms | 0.020 ms (0.6 % of a 3.6 ms tick) |
| ten screwdrivers | 0.128 ms | 0.142 ms (3.7 % of a 3.8 ms tick) |

A verb that synced the physics world and asked every body (nine passes over the world a tick
for the torch and the screwdriver, as the first build did) took 9.32 ms for ten screwdrivers
among the 1 000 blocks, 71 % of a 13.1 ms tick. The work keeps the bodies' boxes up to date with the
bodies that moved since it last looked (`Near`, runtime: the moves log of the physics world)
and asks only the bodies whose boxes are near the tip. The test asserts ten times the share
of the tick (35 %) and five times the cost among no bodies (measured 1.11 times).

## Tests

`apps/gravivarg/tests/tool.rs` and `tool_state.rs`, natively and as wasm under node, with test
tools as data (`tests/tooling/mod.rs`: a welder that loads rods and welds weldable parts that
touch with the arc on, a driver with screws, bolts and nuts, a cutter, a maker that spawns and
destroys pellets, a wand whose script counts what it hears):

- the kit from the tables (a mod's row replaces a tool, a file with a bad row left out with the
  reason), bad defs refused on write, verbs read back as written, every new type's layout
  trace complete and the kit's layout naming no verb, a world without tools leaving the kit
  out of its image;
- every verb and every refusal note, `tool_started` / `tool_done` / `tool_refused` /
  `tool_work` and their data, the effect stream, what a tool shows;
- a hand's work held across ticks, let go early (the progress lost), a tool dropped mid-work,
  two hands at once, two hands on one tool (the work goes on for the hand that holds `work`),
  a hand without a tool ignoring `work`, `use` ignored with a tool, the F key, the grip snap
  and its fallback, `tool.use {on}`, what a tool is not;
- principle 5, the session (frames, restore at every tick, project save and open, the hash
  pinned natively and in wasm), at rest, cost.

The core kit in a player's hands, `apps/gravivarg/tests/hand_tools.rs` (natively and as wasm
under node), in the start scene with the hand driven as a player drives it and F pressed and
held through `input.press`:

- the torch from the shelf: taken by its grip, turned down, a rod loaded from the shelf's
  stack, F held at the seam of two steel rods on one layer: the arc on and sparks emitted, the
  weld at the 40th tick at the row's strength, the rod burnt; with the jaw empty, `no weld rod
  loaded` and nothing made; a seam of wood and steel refused, the rod kept;
- two hands: one holds a rod to the seam in the air, the other welds it; lifted, both come;
- the screwdriver: two screws loaded from the shelf, two parts on adjacent layers fixed with
  two presses of F held 30 ticks, one screw taken out again in 20 ticks, back in the tool;
- a bolt and a nut against a screw: each fixes a hanging rod, pulled down harder every tick
  until it lets go; each breaks where its strength says, the bolt at about three times the load;
- old worlds that name the retired items (a scene with a `welder` kit, a project with a welder
  and a screw item) load with a warning; the old screw is loaded as a consumable;
- the kit at rest writes nothing.

Regression tests, each of which failed before its fix (natively and as wasm under node):

- `tool_play.rs`, the kit as a player drives it in the start scene: a refused torch says why on
  the status line; the empty torch loads the rod its jaw is put on; a weld rod welded into a
  frame stays in it; a seam one layer back is named (hop back: Q); the screwdriver at work is
  seen and heard (`screw_drive`); a full screwdriver at a screw says it is full; the parts
  panel's words;
- `tool_agent.rs`, what a cold agent reads: the quick start's `tool.use` welds in the workshop's
  gravity; `tool.load`'s example loads what a tool holds; tool.md says where the tools are
  held; workshop.md's Tools section and its links; "tool" means one thing in the API
  (`build.catalog`'s `item`, the editor's `what`); every `<group>.<verb>` the system docs and
  ARCHITECTURE.md name is a method the engine has (or a system, or a listed gauge, field or
  retired name), every link between the docs lands on a heading, and ARCHITECTURE.md's
  table of the plugins' systems is what the engine registers (stage, name, order);
- `tool_kit_state.rs`: a long session of the core kit among bends under a hand and a motor and
  the editor's modes (its hashes pinned natively and in wasm, `golden_...`), restored at every
  tick and saved as a project; hostile tables, scripts, calls and `tool.Tool` data; what a
  worked tool costs among resting bodies (below, "Cost").

`fixing_tools.rs` holds what the screw item's tests pinned, through the screwdriver (no screw
into the part an axle turns, no second fixing where one holds the two, the order of a screw's
bodies); `workshop.rs` the torch and the screwdriver at the limits (connectors, layers far out
of range) and in the refusals.

## Known limits

- A tool is worked where it points: a player turns the torch down to weld from above, and the
  hand's grip snap puts it by its back end; there is no aim assist for the tip.
- `effect` is a stream while the verb is worked; there is no one-shot effect for a verb done
  (the connector's own effects, a weld's sparks when it breaks, are joint.md's).
- A tool works only on parts (bodies with a shape that are buildable); it never works on a
  tool, a hand, a pin, a connector's own body or the board.
- `tool.use` works a tool where it is and holds it still there (`tool.Steady`): an agent puts
  it at the work first (`build.spawn` turned, `editor.move`, or a hand), and a hand cannot take
  it until the work ends.
- **What a join makes is one of the connector kinds**: a `touching` join makes a `weld`, drawn
  as the weld's bead and "Welded" in the inspector, whatever the tool. A glue gun as a row of
  the table (ADR 0009 §6) glues wood with welds of its strength; a def cannot name what its
  join is called or how it looks. That needs connectors described by data (a `makes {kind,
  look?, name?}` the joint plugin draws and names, or new connector kinds), not a row: open.
- The consumables of the core kit are real steel parts of 0.4 to 1.7 g: a hand pushing one
  at the bench or slamming onto it squeezes it up to a few millimetres until it lets go
  (workshop.md, Known limits). The tools themselves (5.5 and 6 g) are held off like any part.
