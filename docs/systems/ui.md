# UI: panels as data, drawn with Dear ImGui (crates/gv_ui)

## Purpose

The game's and the editor's UI, built so that an agent can compose and restyle it quickly:

- **Panels** are JSON documents (`/ui/*.ui.json` in any package, or `ui.define`). A panel is a
  tree of widget nodes; properties are `{expression}` templates over the panel's **data
  sources** (read-only API calls), the UI **state** and the viewport (`ui`). Events run
  **actions**: call an API method, set or toggle UI state.
- **Themes** are JSON too (`/ui/*.theme.json`, `ui.theme {define}`): colours, sizes and *role*
  colours by name. Panels never name a colour of their own (`"style": "primary"`,
  `"color": "danger"`), so one `ui.theme` call restyles everything.
- **Views**: every frame the shown panels expand into a tree of views with stable ids.
  `ui.tree` returns it, `ui.act {id}` acts on one: an agent drives the UI without pixels, and
  tests do too.
- The UI is **host state**: never hashed, saved or rolled back. It changes the game only by
  calling the API, exactly like an agent; a UI action that a method refuses shows the error
  and changes nothing.

Dear ImGui (`third_party/imgui`, v1.93.1, unmodified, see its VENDORED.md) lays the views out
behind a flat C shim (`crates/gv_ui/cpp/gv_imgui.cpp`); the backend turns its draw lists into a
neutral `gv_ui::UiDraw` that gv_gfx draws over the scene. Nothing outside gv_ui knows ImGui.

## Quick start (what an agent sends)

```
call ui.list                                   # panels, files, problems, theme, backend
call ui.tree {panel: "toolbar"}                # the views (id, type, label/text/value, enabled)
call ui.act {id: "toolbar.run"}                # press Start
call ui.act {id: "parts.filter", value: "gear"}       # type into a field (change)
call ui.act {id: "inspector.x", event: "commit", value: 50}
call ui.theme {name: "blueprint"}              # restyle everything
call ui.define {doc: {...}}                    # add or replace a panel (checked, with the place of a mistake)
call ui.load                                   # read the /ui/ files again after editing them
screenshot                                     # see it (headless or windowed engines)
```

`ui.kinds` lists the whole vocabulary: node kinds with their properties and events, actions,
expression functions. Mistakes are reported when the panel is defined, with their place:
`root.children[1].on_change: unknown key 'parms' (similar: ["params"])`.

## Panel documents (`gv-ui/1`)

```json
{ "format": "gv-ui/1", "name": "sim", "order": 0,
  "data":  { "sim": { "call": "sim.status" }, "projects": { "call": "project.list", "every": 0 } },
  "state": { "speed_open": false },
  "root":  { "type": "window", "title": "Simulation", "anchor": "top", "children": [
    { "type": "button", "id": "sim.run", "label": "{sim.paused ? 'Start' : 'Pause'}",
      "on_click": { "call": "{sim.paused ? 'sim.resume' : 'sim.pause'}" } },
    { "type": "slider", "label": "Speed", "value": "{sim.timescale}", "min": 0, "max": 4,
      "on_change": { "call": "sim.set", "params": { "timescale": "{value}" } } } ] } }
```

- `root`: a `window`, `modal`, `menu_bar` (across the viewport) or `shapes` node.
- `data`: name → `{call, params, every}`. The method must read (no `mutates`, not deferred, not
  `ui.*`). `params` may use `state` and `ui`; the source is read again when they evaluate
  differently. `every`: frames between reads (default 1); 0 = once, and again after any UI
  action (lists that change only when the user acts). A read-once source whose read failed is
  asked again every 30 frames until it answers: a panel that comes up while the content its
  source reads is still loading (`build.catalog` before the part kinds are in) fills in.
  Sources due in the same frame that call the same method with the same params share one call
  (the game's panels read `editor.state {}` in six places: one call a frame, not six;
  `panels_reading_the_same_source_share_one_call_a_frame`).
- `state`: defaults merged into the UI state when the panel is defined (existing values win).
  The state is shared by all panels (`state.dialog.kind` set in one is read in another).
- `order`: panels draw in ascending order; later ones are in front.

Every node takes `id`, `if`, `each` (+ `as`, `index`, `key`), `enabled`, `tooltip`. An explicit
`id` must be unique in the whole UI; under `each` put the item in it (`"parts.kind.{k.kind}"`),
otherwise the copies get `#2`, `#3`… and `ui.list` reports a problem. Without `id`, a path of
kinds and positions (and `key`) is used.

Kinds (properties in `ui.kinds`): `window` (anchor, offset, size, max_size, fill, title_bar,
resizable, collapsible, closable, background, scrollbar, menu_bar, inputs:false passes clicks
through),
`modal` (open), `panel`, `row`, `group`, `collapsing`, `tabs` / `tab`, `table`, `menu_bar`,
`menu`, `menu_item` (shortcut, checked), `text` (style normal|dim|wrap|bullet, color, size),
`heading`, `separator`, `spacer`, `button` (style default|primary|danger|flat, active, small;
width, and align left|center|right for where a narrower label goes: a wider one is cut at the
button's edge, so a row's label in a box of `width: -n` keeps the controls after it in the
window; `a_wide_button_aligns_its_label`),
`toggle`, `radio`, `item` (selectable line; click, double_click), `slider`, `number`, `input`
(hint, lines, password, focus, max; change, submit), `combo` (options), `progress` (value,
text, color: the fill in a role's colour, 70 % opaque so its text reads on both parts;
`a_progress_bar_takes_a_fill_colour`), `swatch`,
`shapes` (lines, rects, circles and text in viewport points, in front of or behind the windows:
selection outlines, guides).

Value widgets take `value` (shown) and report `change` (and `commit` / `submit`), or `bind:
"state.x"` (shows and writes that state value).

A window whose `size` is 0 on an axis fits its content on it; ImGui lets such a window grow to
the viewport's height, over what is below it. `max_size: [w, h]` stops it there (0: no limit;
negative: the viewport less that much) and it scrolls past it: the inspector's `[0, -76]` keeps
its read-outs above the status bar (`a_window_that_fits_its_content_stops_at_its_max_size`).
`max_size` takes expressions: the Motors window, anchored bottom left under Parts, stops below
Parts (`-(ui.windows.parts[3] + 42)`), so ten motors scroll instead of running under it.

Shapes take colours like the rest: a role (`warn`) or a theme colour by its ImGui name
(`PopupBg`: the hand panel's band behind a tool's note), so `ui.theme` restyles them too.

The UI font draws Latin-1 and a few symbols (`·`, `°`, `×`, `³`); a character it lacks shows as
`?` (`Ω`, arrows, `≤`, emoji). `ImguiBackend::draws(c)` says which, and
`the_panels_write_only_what_the_ui_font_draws` (apps/gravivarg/tests/readouts.rs) checks every
shipped panel.

### Expressions

`{...}` in any string property. A string that is exactly one `{expr}` keeps the value's type
(`"{catalog.kinds}"` is the array); otherwise the parts are formatted and joined. Paths
(`a.b[0]`, `a["k"]`), literals (`'text'`, `1.5`, `true`, `null`, `[1, 2]`), `! -`, `* / %`,
`+ -` (`+` joins when either side is text), comparisons, `&& ||`, `c ? a : b`, and functions
(`len str num int fmt round floor ceil abs min max clamp contains icontains lower upper
starts_with ends_with join keys values has get default range find where pluck index_of slice`).
Evaluation never fails: a missing value is `null` (data may not have arrived yet).

Scope: the data sources by name, `state`, `ui` (`width`, `height` in points, `scale`, `frame`,
`theme`, `mouse`, `capture`, `windows`: the rect `[x0, y0, x1, y1]` in points of every window
drawn in the last frame, by panel id, so a panel can keep clear of another: the hand's note goes
left of the inspector), loop variables, and in actions `value` (the event's value),
`result` (after a call, in `then`) and `error` (`{code, message, data}`, in `else`).

### Actions

```json
"on_click": [ { "set": "state.dialog.kind", "value": "save_as" },
              { "call": "project.save", "params": { "name": "{state.dialog.name}" },
                "then": { "set": "state.dialog.kind", "value": "" },
                "else": { "set": "state.dialog.error", "value": "{error.message}" } },
              { "toggle": "state.show.parts" } ]
```

A list runs in order; a failed `call` runs its `else` and stops the rest. A call may be any
method that replies at once, `control_only` ones included (the UI is the user); deferred
methods are refused. A refused call is logged (`warn ui: panel 'x': method: message`) and kept
in `ui.list` `problems`.

## Themes

Built in: `dark` (default), `light`, `blueprint`, `brass`. A theme file:

```json
{ "format": "gv-ui-theme/1", "name": "brass", "base": "dark", "font_size": 15, "scale": 1,
  "colors": { "WindowBg": "#1c1814f2", "Button": [0.3, 0.25, 0.2, 1] },
  "vars": { "WindowRounding": 3, "FramePadding": [8, 4] },
  "roles": { "primary": "#c8963c", "danger": "#c24a3a" } }
```

`colors` / `vars` are ImGui's style names (`ui.theme {names: true}` lists them); `roles` are
the engine's: `primary`, `danger`, `ok`, `warn`, `accent`, `dim`. Text is rasterized at the
framebuffer scale, so it is sharp on Retina displays.

## Input: who gets a click

The engine hands every platform event to the UI first (`gv_engine::ui_input`):

- What the UI takes in its last frame (`ui.list` `capture`) does not reach the game: mouse
  presses and the wheel while the pointer is over a window, keys and text while a field is
  being edited or a modal is open. Releases and moves always reach the game, so a drag that
  started in the scene ends there. A touch that began on a window stays the UI's.
- `SceneInput` keeps the events the UI did not take, for host tools (the editor). A host tool
  can **claim** the scene (`claim_scene`): then presses go to the tool and not to the game
  (the editor does this in stasis, so paused clicks are not replayed to the hand later).
- Clipboard: text copied in a field goes to the system clipboard; a paste event reaches the UI.

## Panels the game ships (`packages/core/ui/`)

| File | What |
|---|---|
| `menu.ui.json` | Menu bar: Project (New, Open, Save, Save as, Rename, Delete), Simulation (Start/Pause, Step, Reset, Speed, World scale), Edit (Undo, Redo, Duplicate, Delete, Deselect, moves check), Modes (the editor's edit modes), View (panels, themes), Help |
| `toolbar.ui.json` | Three rows: the mode badge, Start/Pause, Step, Reset, Undo/Redo, the time, then the time speed slider; the edit modes (Select, Axle, Motor, Fix, Bolt, Slide, Spring, Rope); the world scale, moves check and the strength field (in Fix, Bolt, Slide and Spring). At the game's 1280 x 720 it keeps clear of the Parts panel and the Inspector in every mode (`the_toolbar_keeps_clear_of_the_panels_in_every_edit_mode`, effect_look.rs) |
| `parts.ui.json` | Parts browser: search, parts and the hands' tool items from `build.catalog`, spawn layer, Spawn (double-click spawns too) |
| `inspector.ui.json` | The selection: its read-outs (`editor.state {inspect: "{state.show.inspector == true}"}`: a hidden inspector asks for none; what each shows and the method an agent reads it with: [editor.md](editor.md#read-outs-the-inspector)), position and angle fields, turn, layer; its axles (motor on/off, `<` / Stop / `>` / Free, speed, strength; an electric motor's volts, current and speed, `<` / Off / `>` and a throttle slider, its Motor toggle disabled: [power.md](power.md)), what it is fixed to (a row per connector, "Welded to block 57v0", that selects it, in a box that leaves room for a gauge of how near it is to breaking and Remove (`×`): a long label is cut, its tooltip says it whole), a rope's length (shorter / longer); duplicate, delete, deselect. `max_size [0, -76]`: past the status bar it scrolls |
| `motors.ui.json` | Every motor (`build.motors`), one compact row each, in both modes (the remote control of a running machine): `<` runs it back, Stop parks it (on, speed 0: it holds still, a brake), `>` runs it forward (3 rad/s from parked, else its speed's size), Free lets it turn (off); the item names the part, says winch for a drum's motor and shows the speed while it runs, and selects it. An electric motor's row has `<` / Off / `>` instead (throttle -1 / 0 / 1) and shows its volts and speed. With no motors it says how to make one. It stops below the Parts window (`max_size` from `ui.windows.parts`) and scrolls past it |
| `status.ui.json` | Project name, the editor's last note (gone 180 ticks into a run) or the error of the last refused action, what the tool in the player's hand says when it refuses (`ed.tool_note`, in the warning colour, after a `|` when there is a note: "running \| torch: no weld rod loaded"), how to use the edit mode on, key hints (when there is no note) |
| `hand.ui.json` | `shapes` behind the windows: what the tool in the player's hand says when it refuses, written by the hand (`ed.tool_note` at `ed.tool_note_at`, in `warn` on a band of the theme's `PopupBg`), only while it has something to say and the hand is on the screen; right of the hand, or left of it where the band would run under the inspector (`ui.windows.inspector`) or off the screen; its `editor.state {}` is the call the status line and the toolbar make (one call a frame for all of them) |
| `overlay.ui.json` | `shapes` behind the windows: the selection's outlines, the edit mode's target and the rope (or a slide's or a spring's first point) being laid (`editor.state {viewport}`) |
| `dialogs.ui.json` | One modal for Open / Save as / New / Rename / Delete project and Help (`state.dialog.kind`) |

They are ordinary panels: an agent restyles them with `ui.theme`, replaces one with
`ui.define` (same name), hides one with `ui.show {name, shown: false}`, or edits the file and
calls `ui.load`. What they do is in [editor.md](editor.md).

## Engines without a backend

`--mode=nogpu` (and tests) run `BackendKind::None`: nothing is drawn and the UI does not run
every frame; `ui.tree`, `ui.act` and `ui.list` build the views on demand (the first call reads
the `/ui/` files). Headless engines run ImGui offscreen, so screenshots show the UI.

## API

All `ui.*` methods are host state. `ui.define`, `ui.remove`, `ui.show`, `ui.act`, `ui.set`,
`ui.theme`, `ui.input` and `ui.load` are `mutates` + `no_rollback`; `ui.act` and `ui.input` are
also `control_only` (agents and tests, not scripts: they stand in for the user).

| Method | What |
|---|---|
| `ui.list {docs?}` | Panels (shown, order, data sources and their errors, file), files, theme, backend, host, capture, last frame stats, problems |
| `ui.tree {panel?, rects?}` | The views of the shown panels (with screen rects from the last drawn frame) |
| `ui.act {id, event?, value?}` | Act on a view as the user would; returns the calls it made and `ok` |
| `ui.define {doc}` / `ui.remove {name}` / `ui.show {name, shown}` | Panels |
| `ui.state {path?}` / `ui.set {path, value}` | UI state |
| `ui.theme {name?, define?, names?}` | Switch or define a theme; list the style names |
| `ui.input {events}` | Feed raw input (pointer, keys, text) to the widget library, for tests of the real widgets |
| `ui.load {path?}` | Load a file, or read every package's `/ui/` folder again: files read before are read again (no file watcher is needed), new ones are found |
| `ui.kinds` | The vocabulary |

## Tests

- `cargo test -p gv_ui` (and `cargo wtest -p gv_ui`): documents, expressions, views, actions,
  themes, the ImGui backend (draw data, input, capture); a read-once data source that failed
  is asked again until it answers, and not after.
- `cargo test -p gv_gfx`: the `ui.png` golden image (panels drawn over a scene).
- `cargo test -p gv_engine`: input routing (`ui_input`), `ui.load` reading edited and new files.
- `cargo test -p gravivarg --test editor`: the shipped panels load without problems, their ids
  are unique, and every control drives the editor and projects through `ui.act`.

## Known limits

- Web on macOS: ImGui is built without its macOS key behaviour under emscripten, so
  Cmd+C / Cmd+V in text fields may not work in the browser (not checked yet).
- Keyboard navigation (Tab between widgets) is off: keys go to the game unless a field is
  being edited or a modal is open.
