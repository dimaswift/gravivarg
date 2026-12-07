# Editor: hand and stasis modes, moving parts, projects (apps/gravivarg)

## Purpose

The workshop's editing layer, used through the UI ([ui.md](ui.md)), the mouse and keys, or the
API by an agent:

- **Hand mode**: the simulation runs; the ghost hands build ([workshop.md](workshop.md)).
- **Stasis mode**: the simulation is stopped; any part can be picked and moved freely, checked
  only against other parts' bounding boxes (or shapes, or nothing).
- **Start / Pause / Reset / Step / Speed**, and **projects** (create, save, open, rename,
  delete).

`apps/gravivarg/src/editor.rs` (`editor` plugin) and `apps/gravivarg/src/project.rs`
(`project` plugin). The editor is host code: its own state (selection, checkpoint, settings) is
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

**What moves together** (`rigid_set`): a part with everything joined to it — bodies fastened by
screws, welds and rope links, pins on those bodies and the parts locked on them, the pins a part
is locked on, and hands gripping any of it. Picking a pin moves the part it holds (or its host).
A pin fixed to the board moves with the part locked on it (its board position is updated, so the
joint is where it was made when the simulation runs). Something joined to a fixed body (the
bench) cannot move: BAD_STATE names it.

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
- `editor.duplicate {entity?}`: the same kind, turned the same, beside the original.
- `editor.delete {entity?}`: a part with its pins and fasteners (`build.delete`); clears the
  selection.
- `editor.layer {entity?, delta: ±1}`: the part and what moves with it, one layer back or
  forward (`build.shift`; refused with `blocked_by` when the layer is taken there).

## Mouse and keys

In stasis the editor **claims the scene** (`gv_engine::ui_input::claim_scene`): presses on the
scene go to it, not to the hands (so they are not replayed when the simulation starts).
Windows of the UI keep their own clicks.

| Input | Stasis | Hand mode |
|---|---|---|
| Left press | select the topmost part or pin under the pointer (nearest layer first) and drag it on its layer's plane; nothing there: deselect | the hand grabs |
| Wheel, R / T | turn the selection 15° (sliding) | the hand turns |
| Q / E | selection one layer back / forward | the hand hops |
| D | duplicate | — |
| Delete, Backspace | delete the selection | the hand deletes what it holds |
| Escape | deselect | — |
| Space | start | pause |

Keys with Ctrl or Cmd are left alone.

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
| `editor.state {viewport?}` | host | Mode, paused, tick, time, timescale, the selection (kind, what, layer, pos, rot, deg, joined count; pins: host, locked, motor), checkpoint, check, spawn layer, note, blocked_by, dragging, pointer; with `viewport: [w, h]` (points) the overlay shapes |
| `editor.start` / `editor.pause` / `editor.reset` | mutates, no_rollback, control_only | Modes (above) |
| `editor.select {entity \| null}` | mutates, no_rollback, host | Select a part, pin, screw or weld (or nothing) |
| `editor.pick {pos, layer} \| {screen}` | host | What is under a world point on a layer, or under a normalized screen point (topmost) |
| `editor.move {entity?, to? \| by?, rot? \| turn?, check?, slide}` | mutates, control_only | Move (stasis only); default entity: the selection |
| `editor.layer`, `editor.spawn`, `editor.duplicate`, `editor.delete` | mutates, control_only | Above |
| `editor.settings {check?, layer?}` | mutates, no_rollback, host | The default check and the spawn layer |
| `project.*` | see above | Projects |

## Tests

`cargo test -p gravivarg --test editor` (and `cargo wtest -p gravivarg`): modes and the
checkpoint rules, moves of joined sets (screwed rods, a board pin with its gear), box checks,
old overlaps left to the shapes, slides that stop at a thin part, spawning clear of boxes,
duplicate / delete / layers, the mouse and keys through `ui_input::platform_event` (pick, drag,
a fast flick across a rod, turn, layer, duplicate, delete, Space), projects in memory storage,
and the shipped panels driven through `ui.act`.

## Known limits

- With `boxes`, gears cannot be pushed into mesh (their outlines overlap first): use `shapes`
  for that, or put them with `check: none`. Gears that already mesh can still be turned and
  moved apart with `boxes`.
- Projects keep no undo history; Reset goes back only to the last Start.
