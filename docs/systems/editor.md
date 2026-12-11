# Editor: hand and stasis modes, moving parts, projects (apps/gravivarg)

## Purpose

The workshop's editing layer, used through the UI ([ui.md](ui.md)), the mouse and keys, or the
API by an agent:

- **Hand mode**: the simulation runs; the ghost hands build ([workshop.md](workshop.md)).
- **Stasis mode**: the simulation is stopped; any part can be picked and moved freely, checked
  only against other parts' bounding boxes (or shapes, or nothing), and connected with the
  **tools**: Axle, Motor, Fix, Rope. Edits can be undone.
- **Start / Pause / Reset / Step / Speed**, and **projects** (create, save, open, rename,
  delete).

`apps/gravivarg/src/editor.rs` (`editor` plugin), `apps/gravivarg/src/tools.rs` (the tools) and
`apps/gravivarg/src/project.rs` (`project` plugin). The editor is host code: its own state
(selection, tool, checkpoint, undo history, settings) is
never saved or hashed; it changes the world only by editing components between ticks, like an
agent's `entity.set`, so everything it does is deterministic simulation state afterwards.

## Modes

**Stasis is the paused simulation** (`app.control.paused`); hand mode is running. No new
simulation state, so state hashes and goldens are unchanged by the editor. `--paused` engines
(nogpu, headless, tests) start in stasis; the windowed game starts in hand mode.

| Action | What happens |
|---|---|
| `editor.start` (Start, Space in stasis) | Remembers the world (a snapshot, the **checkpoint**) and runs. When nothing changed since the last pause (same state hash), the old checkpoint is kept: Start, Pause, Start, Reset goes back to the first Start. |
| `editor.pause` (Pause, Space in hand mode) | Stops: stasis. |
| `editor.reset` (Reset) | Restores the checkpoint and stays in stasis. Refused (BAD_STATE with a hint) before the first Start or after a project is opened. |
| `sim.step {ticks}` (Step) | Runs ticks in stasis; the next Start takes a new checkpoint (the world changed). |
| `sim.set {timescale}` (Speed) | 0..16 (the toolbar slider: 0.05..4, the menu: 0.1..4). |

## Moving things (stasis)

**What moves together** (`editor::moving_set`): the part's **tied** set, the widest of the four
rules of `build::connected_set` ([joint.md](joint.md#one-connectivity-rule-buildconnected_setworld-root-rule);
`joint.connected {entity, rule: "tied"}` reads it) — bodies fastened by screws, bolts, welds,
rope links, slides, springs and docks, parts tied together by a rope (`build.rope`), pins on
those bodies and the parts locked on them, the pins a part is locked on, and hands gripping any
of it. A rope tied to the bench or to a point of the board does not hold a part back: the part
moves alone and the rope pays out what the move needs (moved closer, it keeps its length and
hangs slack). Picking a pin moves the part it holds (or its host).
A pin fixed to the board moves with the part locked on it (its board position is updated, so the
joint is where it was made when the simulation runs), and so does the **point of the board** a
slide or a spring holds a part to: the rail stays through its part and turns with it, the
spring keeps its length. Something joined to a fixed body (the bench) cannot move: BAD_STATE
names it. A selected fastener or rope moves nothing: it goes where its bodies go.

The set has a cap of 2 048 bodies and 2 048 connectors (`MAX_SET`). A larger one is **refused
whole** ("more than 2048 bodies or connectors are joined to it"), never moved in part;
`editor.state` says `set_cut: true` for such a selection. Nothing the `build.*` and `joint.*`
methods make comes near it (1 024 parts, 1 024 connectors).

**Checks** (`editor.settings {check}`, per move `editor.move {check}`; the toolbar's Check):

- `boxes` (default): bounding **outlines**: each collider's bounding box turned with its body,
  cut to the shape's axis-aligned world box (`gv_physics::layers::box_outline_at`). A round
  part's outline does not grow when it turns; a turned bar's stays slim.
- `shapes`: the real collider shapes (meshing gears can be put together).
- `none`: anything goes, through other parts.

A move is refused (or a slide stops) when a moved body would go into something that does not
move with it, on its layer (or into layerless bodies like the bench), deeper than 0.5 mm
(`OVERLAP_TOLERANCE`; parts resting on each other sink a little). Where two outlines overlapped
already (meshing gears, a bar across a wheel), **the shapes decide**: moving out of it, along it
or turning in it is fine until the shapes meet; shapes already inside each other (put there with
`check: none`) may only come apart — neither their depth nor their outlines' shared area may
grow. Positions stay inside the workshop (|x|, |y| ≤ 10 m).

`editor.move {to}` is a **placement**: it goes there if it fits there, whatever lies between.
`editor.move {..., slide: true}` and every drag go **along the way** (checked every 1.5 mm /
0.05 rad, at most 512 samples) and stop at the first thing in it, then halve the last step 12
times; the reply says `fraction` and `blocked_by`, and the overlay outlines the blockers in red.

After a move the moved bodies stand still (velocities zeroed), pins and fastener marks follow
their bodies, and the physics world is synced.

## Spawning, duplicating, deleting, layers

- `editor.spawn {kind, layer?, near?, rot}`: a catalog kind (`build.catalog`) at a free spot near
  `near` (default: the middle of the view on that layer) — first where its shape touches nothing,
  then moved on to where the editor's check finds it clear too, so it can be moved and turned at
  once (`box_clear: false` when there was no such spot near). It becomes the selection.
- `editor.duplicate {entity?}`: the same kind, turned the same, beside the original (a selected
  machine: the whole machine, below). A part or a tool item only (a connector is refused: "is not a part or tool"); the inspector's
  Duplicate button is on only when the selection is one (`ed.selected.what` is `part` or
  `tool`: it was on for a selected weld and always refused, stage 4's review).
- `editor.delete {entity?}`: a part with its pins and fasteners, or a connector of any kind (a
  slide or a spring to the board takes its board point along) (`build.delete`); clears the
  selection.
- `editor.layer {entity?, delta: ±1}`: the part and what it **carries**, one layer back or
  forward (`build.shift`; refused with `blocked_by` when the layer is taken there). Carried is
  narrower than what a move takes: what is fastened to the part, the pins it hosts and the
  parts on those pins, but not the host of the pin the part itself turns on, and nothing over
  a rope. A chassis goes with its wheels; a wheel comes off its axle and goes alone. A part
  held to the board by a slide or a spring does not change layer.

## A machine (stasis)

A **second click on the selected part** (or the inspector's "Whole machine", or
`editor.select {entity, machine: true}`) selects the **machine** it is in: its bound set, the
same the `machine.*` methods take ([machine.md](machine.md#in-the-editor-and-the-hand)). The
inspector shows its name, how many members (parts and scripts) and its root, and under them,
wrapped to the panel's width, what the edits do and that Escape goes back (dimmed), with "Just
this part" to go back; the overlay outlines every member. Then:

- a **drag** moves the whole machine by its pivot along the way (`machine::whole`, the same as
  `machine.move {slide: true}`, with the editor's check), and `editor.move` places it; what
  hangs on its ropes (a crane's load) comes along, as when its part is dragged. The way is
  checked against the bodies near each of its bodies (a grid of boxes built once a drag, the
  machine's own left out), so a drag costs what the machine has, not the square of it (1 024
  welded blocks by 0.3 m: 0.13 s in the test profile, 4.9 s before); a drag to the edge of the
  workshop stops there with every part inside; an `editor.move` that would put a part outside
  is refused, naming those parts (`data.outside`, outlined as blockers are);
- **turn** (buttons, wheel, R/T) turns it about its pivot; **layer** (buttons, Q/E) shifts it
  all or nothing (`machine.shift`);
- **Duplicate** (D) copies it whole (`machine.copy`) beside itself, right, left, below or above
  (k times its width or height and a centimetre, k = 1..3: the first with room), and selects
  the copy as a machine;
- **Delete** removes it at once, members, connectors, pins of the board, root and scripts (no
  tick runs in stasis: no `destroyed` signals, as for a part);
- **Escape** goes back to the part, a **click** elsewhere selects what is there (nothing:
  nothing).

Undo takes a machine edit back as any other (the history is the world). A machine held by a
hand, or held to the bench by a fastener, is refused with what holds it, as `machine.move` is.

`editor.state` says `machine_root` when the selected part is in a rooted machine, and for a
machine `what: "machine"`, `kind` (its name, else its kind, else "machine"), `machine {root,
name, kind, bodies, scripts, members, connectors, pivot_body}`. A machine kind picked in the
parts panel's "Machines" is spawned whole and selected as a machine.

**Devices** (stage 6 C): the battery, electric motor, wire, button and lamp are rootless
machine kinds; the parts panel lists them among the parts (after the rope, before the tool items), and a double click
spawns one whole in the middle of the view on the Layer slider's layer, selected as a machine
(so `editor.move` and a drag move it whole: a wire's pivot is `plug_a`, and the cable and
`plug_b` come along as what is tied to it). The inspector's layer buttons put a wheel, gear or
drum spun from the panel onto the electric motor's pin (one layer behind it: it locks there).
The Motors panel lists a powered pin with its net's volts and speed (`< Off >  pin 46v0 9.0 V
6.0`): `>` runs it (throttle 1), `<` the other way, `Off` holds it (throttle 0)
(`the_motors_panel_sets_a_powered_motors_throttle` in `tests/devices.rs`).

## Tools

What a click on the scene does in stasis (`editor.tool {tool}`, the toolbar, the Tools menu, a
key). Each tool makes what the matching `build.*` call makes ([workshop.md](workshop.md#building-by-pointing-axles-motors-fixings-ropes)),
at the point under the pointer on the plane of the topmost part there.

| Tool | Key | A click |
|---|---|---|
| Select | V | picks and drags (below) |
| Axle | A | on a part: it turns on an axle there (through its hub or the nearest hole), on what is right behind it or on the board (`build.axle`); on a motor: it becomes a free axle |
| Motor | M | the same, with a motor (0.2 N·m) that is **parked**: it holds the part still until it is run (`<` / `>` in the Motors panel or the inspector); on a motor that is there it keeps its speed and direction |
| Fix | F | where a part lies over another, a screw (put where it goes through both when the click is just off the edge of the one behind); where it touches one, a weld (`build.fix`). Not on two parts that turn on each other: delete the axle first, or park its motor |
| Rope | C | the first click is where it starts (on a drum: the drum's middle, it winds there); Shift+click adds a point it runs over; a click ends it (`build.rope`, taut) |

- While a tool is on, the overlay shows what it would act on: the part under the pointer
  (green outline; round for wheels, marbles and drums), where the axle, fixing or rope point goes
  (a ring, snapped to the hub or the hole), a label, and the rope being laid up to the pointer,
  with each point it runs over drawn on its part's layer. A selected rope is outlined as it is
  drawn (from the rim of its drum). The status line says how to use it.
- The status line's note (what the last edit did or why it was refused) goes once the
  simulation has run 180 ticks past it (`NOTE_TICKS`; 3 s); in stasis it stays.
- After a click the editor selects what it made (the part on a new axle, the screw or weld, the
  rope), so the inspector shows its controls at once; the tool stays on for the next click.
- **There is no tool for bolts, slides and springs yet** (stage 7 of ADR 0009 brings them):
  make them with `joint.make` ([joint.md](joint.md#making-jointmake-kind-a-b-at-)). Once
  made, the editor treats them as it treats a screw: `editor.select {entity}` selects one
  (a click picks pins, ropes and parts, not a fastener's mark: that is so for screws and welds
  too), the inspector of a part says how it is held and to what ("Bolted to 9v0", "On a slide
  to the board", "On a spring to 12v0") with a Remove button for each row, `editor.delete`
  removes them, undo brings them back, and their parts move with them.
- A refused click changes nothing and the status line says why ("nothing there", "it is fixed
  to 9v0 (screw 12v0): it could not turn"...).
- Escape or a right click drops the rope being laid; with none, it goes back to Select; then it
  deselects.
- Agents can click too: `editor.tool {tool?, click: [sx, sy], shift}` (normalized screen
  position), or `editor.tool {tool?, at: [x, y], layer, shift}`: a click where that world point
  of that layer's plane is drawn, landing on whatever is drawn there nearest the camera, as the
  mouse's would. The reply says where it `clicked` (screen). `editor.pick {screen}` says what a
  click there would hit, the world point (`at`) and, with a tool on, what the tool would do
  there (`aim`); `editor.pick {pos, layer}` says what is at a world point and where it is on
  screen. Or call the `build.*` methods with world points.

## Undo and redo (stasis)

`editor.undo` / `editor.redo` (Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z or Ctrl+Y, the toolbar, the Edit
menu) go back and forth over edits made in stasis: moves, spawns, deletes, layers, tools, motor
and rope settings, API calls. The editor looks at the world every 6 frames in stasis
(`HISTORY_EVERY`, and at once before an undo or a Start) and keeps the world as it was before each
change it sees: a drag is one edit. 64 are kept (`HISTORY_MAX`). Starting remembers the world as
it was, so an undo after a run goes back to it, as Reset does. A new edit drops what could be
redone; opening or starting a project clears the history. Undo is refused while the simulation
runs. The history is snapshots in memory: host state, never saved.

## Mouse and keys

In stasis the editor **claims the scene** (`gv_engine::ui_input::claim_scene`): presses on the
scene go to it, not to the hands (so they are not replayed when the simulation starts).
Windows of the UI keep their own clicks.

| Input | Stasis | Hand mode |
|---|---|---|
| Left press | Select: the topmost pin, rope or part under the pointer (nearest layer first), and drag it on its layer's plane (a rope is not dragged); nothing there: deselect. Another tool: use it there (Shift: a point a rope runs over) | the hand grabs |
| Right press | drop the rope being laid, else back to Select | the hand materializes |
| V / A / M / F / C | tools: select, axle, motor, fix, rope | — (M spawns a motor item) |
| Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z, Ctrl+Y | undo, redo | — |
| Wheel, R / T | turn the selection 15° (sliding) | the hand turns |
| Q / E | selection one layer back / forward | the hand hops |
| D | duplicate | — |
| Delete, Backspace | delete the selection | the hand deletes what it holds |
| Escape | drop the rope being laid, else back to Select, else deselect | — |
| Space | start | pause |

Other keys with Ctrl or Cmd are left alone.

## Projects

A project is a save (`save.*`, [persistence.md](persistence.md)) named `project-<name>`: the
whole world as it was, so it opens exactly as saved. Names: 1 to 56 of `A-Z a-z 0-9 _ -`.
Errors from saves are told in project names (`project 'gearbx' not found`, `similar:
["gearbox"]`).

| Method | What |
|---|---|
| `project.list` | `{current, projects: [{name, label, tick, unix_time, entities, error}], storage, persistent}` |
| `project.save {name?, label?}` | Save as the open project or a new name (keeps the old label unless given); it becomes the open project |
| `project.open {name}` | Load it, in stasis; no checkpoint (Reset is refused until Start) |
| `project.new {name?}` | The scene the game booted, loaded fresh (`scene.load {clear: true}`), in stasis, its starter kit made at once; unsaved until `project.save` |
| `project.rename {name, to}` / `project.delete {name}` | Rename or delete the saved project (the world on screen stays) |

Saves live in `.gravivarg/saves/` natively (or `$GV_DATA_DIR`), IndexedDB on the web.

## API

| Method | Flags | What |
|---|---|---|
| `editor.state {viewport?}` | host | Mode, paused, tick, time, timescale, the selection (kind, what, layer, pos, rot, deg, `set`: how many move with it, `set_cut`: more than the cap are joined to it; `axles` `[{pin, part, host, pos, motor}]` for a part or pin, `fixed` `[{entity, kind, how, to}]` for a part (its fasteners by entity; `how`: "Screwed", "Welded", "Bolted", "On a slide", "On a spring", "Docked"; `to`: the other body, or "the board") and `ropes`; `kind`, `bodies` and `travel` + `sprung`, or `rest_length` + `stiffness` + `damping`, for a selected fastener; `ties`, `length`, `hang`, `drum` for a rope), checkpoint, check, spawn layer, note, blocked_by, dragging, pointer, `tool`, `tool_help`, `rope` (points laid), `hover` `{part, pin, layer, at, snap}`, `undo` / `redo` counts, `scale`; with `viewport: [w, h]` (points) the overlay shapes |
| `editor.start` / `editor.pause` / `editor.reset` | mutates, no_rollback, control_only | Modes (above) |
| `editor.select {entity \| null}` | mutates, no_rollback, host | Select a part, a pin, a rope or a fastener of any kind but a rope's own links (or nothing) |
| `editor.pick {pos, layer} \| {screen}` | host | What is under a world point on a layer (`{hit, screen}`), or under a normalized screen point, topmost (`{hit, at: {pos, layer}, tool, aim}`) |
| `editor.move {entity?, to? \| by?, rot? \| turn?, check?, slide}` | mutates, control_only | Move (stasis only); default entity: the selection |
| `editor.layer`, `editor.spawn`, `editor.duplicate`, `editor.delete` | mutates, control_only | Above |
| `editor.settings {check?, layer?}` | mutates, no_rollback, host | The default check and the spawn layer |
| `editor.tool {tool?, click? \| at? + layer?, shift}` | mutates, no_rollback, host | Read or pick the tool; `click: [sx, sy]` clicks with it at a normalized screen position, `at` + `layer` where that world point is drawn (stasis) → `{tool, how, rope, note, selected, clicked}` |
| `editor.undo` / `editor.redo` | mutates, no_rollback, control_only | Undo and redo (above) |
| `project.*` | see above | Projects |

## Tests

`cargo test -p gravivarg --test editor` (and `cargo wtest -p gravivarg`): modes and the
checkpoint rules, moves of joined sets (screwed rods, a board pin with its gear), box checks,
old overlaps left to the shapes, slides that stop at a thin part, spawning clear of boxes,
duplicate / delete / layers, the mouse and keys through `ui_input::platform_event` (pick, drag,
a fast flick across a rod, turn, layer, duplicate, delete, Space), projects in memory storage,
and the shipped panels driven through `ui.act`.

`cargo test -p gravivarg --test machine_whole` (`the_editor_selects_and_edits_a_machine`): a
second click selects the machine, the inspector's text and buttons, the overlay on every
member, a drag, a turn about the pivot, a layer, `editor.move`, Duplicate and Delete of the
whole, Escape and a click on nothing, all without a tick.

`cargo test -p gravivarg --test tools`: every tool with the mouse and keys (the hover target
and its snap, an axle through a wheel's hub, a new motor parked, a motor that keeps its speed,
back to a free axle,
a refused click on nothing that changes nothing, a screw, a part fixed to its host refused an
axle with the reason, a rope from a drum over a board point to a block with Shift+click,
Escape and right click, a rope picked and deleted, not dragged or moved), undo and redo
(through the API, Ctrl+Z and Cmd+Shift+Z, after a run, refused while running and after a new
project), a move that takes rope-tied parts along and pays rope out to the board, and the
panels: tools, world scale, the Motors panel (back, stop, forward, free) and the inspector's
motor and rope controls, a fixing removed from the inspector. `cargo test -p gravivarg --test
joint`: every kind of fastener selected, described and deleted, the inspector's rows in an
order that a delete does not change, undo after deletes, and a part moved and turned in stasis
with its slide and its spring. Also: tool clicks aimed with world
points (`editor.tool {at, layer}`, `editor.pick`), the overlay's round outlines and the rope
outline as drawn, a note going 180 ticks into a run, and a parked motor's part turned by a move
in stasis holding its new angle when the run starts.

## Known limits

- With `boxes`, gears cannot be pushed into mesh (their outlines overlap first): use `shapes`
  for that, or put them with `check: none`. Gears that already mesh can still be turned and
  moved apart with `boxes`.
- Projects keep no undo history (it is in memory, for the session); Reset goes back only to the
  last Start.
- Undo costs a state hash every 6 frames in stasis and a snapshot per edit (both a fraction of
  a millisecond for the workshop; more for worlds of thousands of bodies).
- **No mode for bolts, slides and springs** until stage 7: `joint.make` makes them (Tools,
  above). Their numbers (a slide's travel and spring, a spring's stiffness) are shown for a
  selected one and cannot be edited: delete it and make it again.
- A fastener's mark is not picked by a click (a screw's head, a slide's rail, a spring's band):
  select it by entity or remove it from its part's inspector.
