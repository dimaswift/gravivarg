# Agent friction log

What got in an agent's way while it drove the real engine through gv-mcp (the session that
became `tools/agent/engine_e2e.py`, plus exploratory sessions against nogpu, headless and node
engines), and what was done about it. Each open item names the owning area and a concrete
proposal. Add new entries at the end of a section; move an entry to "Fixed" with the commit
that fixed it.

## ADR 0009 (items 71–178): what is open, in order of how much it would help

Every item opened while ADR 0009 was built (stages 0 to 8) is marked where it stands below:
`[fixed <commit>]`, `[partly fixed <commit>; open]`, or `[open]` with its proposal. The open
ones, the most helpful first (what an agent meets most often, what can corrupt a result or a
repository, then what costs time in tests and tuning, then the rest):

1. **174** `machine.save` writes a new kind into the source tree by default (it no longer
   replaces one without `replace: true`): refuse the default package when it is the
   repository's `core` and no `package` was given (hint: `package`, `dry_run`, `--packages`).
2. **60 / 92 / 106 / 117** screenshots carry the panels and cannot frame what matters:
   `render.screenshot {panels: false, frame: [entities]}` (no UI, the camera fitted to them).
3. **125** a grab that grips nothing says nothing: `hand.state.last_grab {gripped, nearest:
   {entity, layer}}`.
4. **151** no way to put a tool's tip somewhere: `hand.move {player, tip: [x, y]}`.
5. **120** a structure made in one go is not at rest and breaks what is near its limits:
   `sim.settle {max_ticks, tolerance}`, or joints made pre-loaded from a static solve.
6. **110** measured numbers in documents go out of date: `cargo xtask measure` writes what
   the ignored measuring tests print into a file under version control (this stage measured
   them again by hand).
7. **112** a golden hash says that the state changed, not what: a content hash without the
   layout fingerprints beside the state hash.
8. **168** welds are soft under a stalled motor (one solver iteration in the workshop): more
   iterations or stiffer fixed sets (changes every golden of the workshop).
9. **169** a part resting exactly on the bench is "no room": the box kinds' touch allowance
   for every room shape.
10. **167** a part spawned over a pin does not go on it: `build.spawn` notes a free pin under
    the new part's socket.
11. **166** (the rest) `dock.info` does not say what pushed a plug out: name the body it
    overlapped when it left.
12. **114 / 123 / 82** non-finite and mistyped values are refused without the field's path: a
    `Finite` param type in gv_core; components and table files read through a path-keeping
    deserializer.
13. **175** the catalog lists pin sockets only and counts plugs as bodies: list dock sockets
    with their tag, count plugs apart.
14. **176** two devices in a saved machine share a role: prefix clashing roles with the
    device's kind.
15. **133 / 136** a world at rest still writes `core.Transform2D`, and a version says
    "written", not "what changed": take the column only when a body is awake; a
    `structure_version` for inserts and removes.
16. **118 / 74** `build.follow` and `build.prepare` look at every part every tick (18 % of a
    falling 1 024-block chain's tick): follow what moved and what was made.
17. **79 / 80** impact thresholds cost about 5 % of the physics step, and an impact's impulse
    is part of a slow hit: keep a pair's threshold with the pair in the vendored rapier, and
    report the closing speed with the impact.
18. **86 / 107 / 97** the shares of the tick are measured with the game crate (and gv_audio)
    at opt-level 0: `opt-level = 1` for them in the dev and test profiles.
19. **142** a wall-clock bound in a test moves with the machine's load: a load-free measure (a
    count of the work, or a ratio to a reference measured alongside).
20. **137** the log is the process's, so tests that count warnings race: records carry their
    app.
21. **157** a test run reads the packages of the working tree: `cargo xtask check --commit`.
22. **121** a test engine runs rapier's defaults, the game the workshop's: named
    `physics.Settings` presets.
23. **116** raw data is not in the physics state until a tick, and a refused call syncs it:
    sync at the end of the generic spawn (item 37).
24. **73** async-IO tests swap the backend after the engine has read everything: build the
    engine on the given backend from the first read.
25. **139** an untagged enum in a component breaks binary snapshots silently: round-trip each
    registered component through postcard at registration.
26. **126** nothing fastens a part to the board: `joint.make {weld | screw | bolt}` without `b`
    to a point of the board.
27. **177** a torch left by `tool.use` falls once the weld is made: `tool.use {keep: true}`.
28. **152** no `tool.unload`: spawn what a tool holds at its tip.
29. **138** a machine saved in the browser reaches no catalog: the catalog reads draft
    bundles' kinds, marked as drafts.
30. **128** stepping several ticks before a frame merges their sounds: `sim.step {frames:
    "each"}` and a note in `effect.recent`.
31. **77 / 96 / 124** what a sound is and how loud it is cannot be asked: `audio.analyze`
    (duration, centroid, zero crossings, steps, A-weighted level).
32. **90** pictures can only be compared outside the tools: `cargo xtask img diff` or a gv-mcp
    `compare`.
33. **89** the goldens cannot see what differs between backends: `cargo xtask golden --web`.
34. **91** a program for `run` cannot come from a file: `run {file}`.
35. **105 / 111** looking at an effect takes a program, and the look tools look straight on:
    `effect.preview {name, strength, ages, zoom}` at the start scene's camera.
36. **143** turning a wheel by hand needs `hand.turn`: `hand.crank {center}`.
37. **147** one socket a battery: a splitter kind or a second terminal (data only).
38. **88** a hook that keeps `audio.play`'s voice id depends on the frames: a constant reply in
    hooks, sounds stopped by a name.
39. **87** `assets.reload {force}` answers before its reloads are done: name what is pending.
40. **129** there is no reading of energy: `kinetic_energy` in `physics.body`, a sum in
    `physics.stats`.
41. **130** a torque that hovers at a threshold flickers: the load carries its recent spread.
42. **144** a wire placed by `editor.move` goes by its first plug: `meta.kind.pivot`.
43. **113** (the rest) `build.state` lists in store order: by entity.
44. **115** `editor.undo` does not say what came back: its reply does.
45. **127** a new connector's mark is drawn a tick late: the makers place it.
46. **132** a capture remaps id-shaped strings in `vars`: `CaptureOptions.verbatim`.
47. **135** `joint.connected` has no default rule: `fastened`.
48. **173** `joint.info` takes `joint` where other reads take `entity`: accept both.
49. **122** `build.spawn {kind: "anchor"}` makes an item: the hint names `joint.make` /
    `build.axle`.
50. **81** `build.use`'s reply does not say a motor pin runs: `on` and `speed` in it.
51. **149** `physics.set_gravity` is undone by the workshop's scale: a `note` saying so.
52. **154** a hand's 5 N pushes the lightest consumables into the bench: a press limited by
    the weight of what it touches.
53. **178** a rolled marble meets the button's housing: a ramp or a flush button kind.
54. **102** additive sprites over a light background: blend before the tone map.
55. **103 / 104** test engines have no `user` package, and a frame of 1/60 s is a hair short
    of a tick: `--user=<dir>` / `scene.save {to: "value"}`; `Engine::frame_ticks(n)`.
56. **140** `snapshot.export` answers two shapes: one envelope.
57. **75 / 76** positional structs are accepted, and a refused value is echoed whole: refuse
    sequences where an object is declared; clip echoed values.
58. **72** a huge finite velocity vanishes: quarantine it or hold impulses to `MAX_SPEED`.
59. **83 / 84 / 78 / 98 / 99 / 131** small API gaps in body and audio: say which mass
    `body.info` gives; `audio.stats`; `render_ms` of a sound; `glide` on `set_voice`; a named
    constant for the hold order; a `noise` parameter on `ratchet`.
60. **134 / 148 / 150 / 85 / 141 / 119** the rest: one word for rope segments; a drawn sag for
    slack ropes; old-build checks on a frozen scene; the gate's brief names the tests that copy
    state into scripts; an `EngineConfig` field for the script watchdogs; a test refusing new
    keyword verbs.

## Fixed

| Friction | Fix |
|---|---|
| Checking native vs wasm from MCP needed a manual `node …/gravivarg.js --control=auto` plus `engine_attach`. | `engine_launch {mode:"node"}` builds (or takes `bin`) and runs the wasm build under node, paused, in one call (gv-mcp). |
| The bridge token showed up in tool output: a node engine gets it in argv and `engine.mode` echoes `args`. | Every gv-mcp tool result replaces the token with `<token>` (gv-mcp `util::pretty`). |
| `discover {group}` / `{method}` repeated ≈1 KB of global name lists (groups, builtins, component and resource names) in every reply. | Trimmed to the method schemas; the lists stay in the no-argument summary (gv-mcp). |
| `discover {method:"entity.spawm"}` or `{group:"phys"}` returned an empty list and no error, so a typo looked like "no such feature". | METHOD_NOT_FOUND / INVALID_PARAMS with `data.similar` (`entity.spawn`, `physics`) and a hint (gv-mcp). |
| `screenshot` on a nogpu engine: the engine's hint talks about `--mode=headless`, a command-line flag the agent does not control through MCP. | The error gains `data.tool_hint`: `engine_launch {"mode":"headless"}` (gv-mcp). |
| The `initialize` instructions did not say that engines boot `packages/` content, how Lua is reached, or how to compare native and wasm. | Instructions updated (still 13 lines). |
| No test drove the real engine the way an agent does; `cargo xtask test mcp` only covered the echo engine. | `tools/agent/engine_e2e.py`, run by `cargo xtask test mcp` (and `ci`). |
| ARCHITECTURE §12 quoted a stale "p50 ≈ 3.6 ms". | Replaced with measured figures (trivial call, step, screenshots, node, launch). |
| `cargo xtask help` described `test mcp` as the echo session only. | Help text names both sessions. |
| CLAUDE.md listed `cargo xtask web` as "build + local server" (it only builds) and `cargo xtask cook` as the cook command (it prints usage). | CLAUDE.md and ARCHITECTURE §2 use `web --serve`, `cook check` / `cook cook`. |
| ARCHITECTURE did not describe content boot, the IO backends per platform, the cook commands, node mode or the current test layers. | §1, §2, §11, §13, §15 and §16 updated against the code. |
| (1) `sim.step_until` accepted conditions it could never meet: an unknown `op` or a missing entity ran all `max_ticks` and returned `met:false`. | `op` is an enum (typos are INVALID_PARAMS listing the values); component, pointer, numeric value and a live entity are checked up front; `max_ticks` ≤ 100000; an unmet result has `last_value` (gv_core 8463297). |
| (2) NOT_FOUND errors carried no hint. | Entity NOT_FOUND has `data.entity`, a hint (ids change after loads; `entity.find` / `world.query`) and `data.similar` with the live id of the same index (gv_core d34dcba, 0d02879). |
| (3) The discover summary showed only `mutates`. | Summary entries add `control_only`, `host`, `deferred` and `no_rollback` when set; unknown names and keys in `rpc.discover` itself are errors with `similar` (gv_core 0d02879). |
| (4) `world.schemas` returned `rust_type` next to each NAME. | Only with `world.schemas {debug:true}` (gv_core d34dcba). |
| (5) INVALID_PARAMS replies included the whole params schema even when one field was wrong. | `data.field` names the field and `data.field_schema` is only its schema (with the `$defs` it uses); an unknown field keeps the full `params_schema` and gets `similar` (gv_core 0d02879). |
| #10 A paused headless engine rendered continuously (≈60% of a core while idle). | While paused, headless real time renders only after the tick or the control request count changed; screenshots still render the current state. An idle paused 3 s run: 1.5-2.2 s user CPU → 0.33 s (f3f36e4, engine.md). |
| #11 Large screenshots were slow in the dev build (1280×720: 110-270 ms). | Profiled: the PNG encoder is generic code compiled into gv_gfx at opt-level 0 (~85% of the request), not a pixel loop. `[profile.dev.package.gv_gfx] opt-level = 2`: the whole request 415-538 ms → 18-33 ms on a loaded machine (1f399d0, render.md "Screenshots in dev builds"). The MCP `screenshot` tool was still slow at that size until #18. |
| #12 `physics.contacts` lagged the motion by 1-2 ticks. | Not an ordering bug: rapier runs collision detection at the start of its step, so contacts come from the poses before the step (plus speculative contacts). physics.md "Contacts are one step behind the poses" explains it and what to step; `contacts_are_one_step_behind_the_poses` pins it (f030c65). |
| #13 Physics bodies without `render.Visual` were invisible in screenshots, with nothing saying why. | `render.debug {"physics": true}` draws the `physics.debug_shapes` outlines every frame (gv_engine's `engine.physics_overlay` feeds gv_render's `OverlayLines`), and a `render.screenshot` of a frame that drew nothing carries a `hint` naming it (d6021e5). |
| #14 Feature unification rebuilt the engine between `cargo build -p gravivarg -p gv-mcp` and `cargo run -p gravivarg`. | The engine declares the features gv-mcp's tree enables (serde `rc`, memchr, syn 2/3): identical unit graphs, and the second command compiles nothing (57c329a, tooling.md "Feature unification"). |
| #7: `engine.mode.args` echoed `--control-token=<token>`: gv-mcp redacted it, but any other client (a Lua script, a log) saw the secret. | `EngineConfig` keeps `args` with the token replaced by `<redacted>` (`--control-token=T`, `--control-token T` in any spelling, `token=` in a `--control` URL; gv_engine `config::redact_args`). Tests: `config::args_are_kept_without_the_token`, e2e `engine_mode_args_hide_the_control_token` (native and wasm). |
| #6: node engines could not see environment variables, so gv-mcp passed the token in node's argv; a web launch put it in Chrome's argv (the page URL's fragment). Both were readable through `ps`. | apps/gravivarg calls `gv_platform::web::import_node_env()` first: node's `GV_*` variables reach `std::env`, and gv-mcp passes `GV_CONTROL_TOKEN` in the environment. A web launch hands the token to its dev server on stdin (`launch-token`); the page fetches it once from `/__gv/launch-token`. Tests: `gv_platform` `node_env_reaches_std_env` (wasm), gv-mcp `the_token_is_in_no_page_url`, xtask launch-token tests, and `mcp_e2e.py` checks that no `ps` argv holds the token. |
| #9: every node call cost a frame (p50 16–17 ms vs ≈0.5 ms natively): the wasm main loop runs on a ~16 ms timer and the hub pumped once per frame. | Under node every incoming control message calls `Engine::pump_message` (gv_engine `idle_pump`, through `gv_control::set_message_waker`): requests are served at once, between ticks as at a frame start. Trivial call p50 0.8–1.9 ms (load 115–140). Test: `engine_e2e.py` asserts the node p50 is under 8 ms (it was 16.8 ms before), and its node == native hashes still match. |
| #18: the MCP `screenshot` tool was slow at 1280×720 in dev builds (p50 110-234 ms while the engine's own reply took 30-35 ms). | Profiled in gv-mcp: re-encoding the downscaled display copy at png's default (Balanced) compression took ~90 ms; Fast takes ~6 ms for ~20% more bytes, and the full-size file is the engine's PNG anyway. `[profile.dev.package.gv-mcp] opt-level = 2` because the generic png and serde_json code runs there (fast encode 44 → 5 ms, a 1.3 MB JSON round trip 27 → 1 ms); png's own crates at opt-level 2 changed nothing. Now p50 51 ms (raw `render.screenshot` 35 ms). |
| #19: `snapshot.hash` (and `step {hash:true}`) cost ~10 ms on the sandbox world in the dev engine once physics had stepped (0.6 ms at tick 0), so a `batch` of five reads took ~19 ms. | Generic serde/postcard/rapier code instantiated in gv_core and gv_physics ran at opt-level 0 (dependencies were already at 3). `[profile.dev.package.gv_core]` and `gv_physics` `opt-level = 2`: hash 10.3 → 1.9 ms, `step 60` engine wall 8.9 → 7.1 ms, about +1 s per incremental gv_core rebuild; goldens unchanged. |

| #28: small parts fell through each other and stayed stuck (workshop: a dropped rod ended 8 mm inside another, 33 pairs stuck for good after a push). Four causes, none of them gravity: one collision pass per tick, soft contacts, perforated compound colliders that interlock, and the solver order kicking parts that land on two points. | `physics.Settings.substeps` and `contact_frequency`, `physics.RigidBody.soft_ccd`, `{"asset": {"solid": true}}`, and one solver iteration with several sweeps in the workshop scene (physics.md "Small, fast parts", workshop.md "Stability"). Tests: gv_physics `tests/stability.rs`, the stability tests of `apps/gravivarg/tests/workshop.rs` (native and wasm), golden rover on a marble pile. |
| #29: nothing told an agent that bodies were inside each other: `physics.contacts` lists touching pairs with impulses, not depths, and the solver's own penetration is not what is on screen. | `physics.overlaps {entity?, min_depth?, limit}` measures the shapes where they are: `{overlaps: [{a, b, depth}], count, deepest, tolerance}`. |
| #30: a motor pin barely turned a light part (an acceleration-model joint motor scales its gain by the driven inertia, so a 30 g wheel got a few thousandths of the torque limit) and a rod on a motor pin sagged under its own weight. | The workshop's pin motor is a force-model motor with a fixed gain (`MOTOR_GAIN`) up to `max_torque` (tests `a_motor_turns_a_light_part_against_its_weight`, `a_motor_wakes_a_sleeping_mechanism`). |
| #31: a solid hand crushed what it pressed on (0.3 kg and 15 N on 10–50 g parts: stacked rods 5–8 mm inside each other, some for good). | The hand is 0.1 kg, pulls with at most 5 N and has soft CCD (workshop.md "The hand"; tests `a_hand_pressing_on_a_stack_does_not_crush_it`, `a_part_pushed_into_the_kit_comes_out_again`). |
| #32: an edited panel file did not change the UI: `ui.load` only looked for new files, and a headless engine has no file watcher, so the cached text was parsed again (an agent had to know `assets.reload`). | `ui.load` reads every file it loaded before again (and remounts to find new ones; on the web the scan waits for the mount): test `ui_load_reads_edited_and_new_panel_files` (gv_engine e2e, ui.md). |
| #33: an explicit `id` on a node with `each` gave every copy the same id (`menu.speed`, `menu.speed#2`, …): `key` names only automatic ids. | ui.md says to put the loop item in the id (`"parts.kind.{k.kind}"`); `ui.list` reports the duplicates as problems and the editor test asserts there are none. |
| #23: no rope joint: a chain of revolute joints stretched under a load. | `physics.Joint` kind `rope` (`length`; slack closer, a hard limit further; `STATE_FORMAT` 4); the workshop's ropes are rope joints from their last point (physics.md, workshop.md). |
| #21: `physics.body`'s collider `aabb` was loose for rotated compound shapes (the turned local box): "just above the part" computed from it was millimetres off. | `aabb` is the tight world box: the union of the parts' boxes for a compound, the corners for a polyline. `gv_physics::collider_box(world, collider, at)` gives the same box for a collider that is not spawned yet (room for a prefab). Tests `tests/boxes.rs` (every shape kind at 9 angles, bit-equal to `physics.body`; physics.md, World boxes). |

Found by an agent building a crane on wheels through gv-mcp (six parts, a screw, two motor axles,
a rope from a drum over the boom to a block; hoist, drive, lower, both ways):

| Friction | Fix |
|---|---|
| #38: a block could not be spawned resting on the bench: the room check was a circle around it (refused 4.5 mm above the bench), and the hint suggested `force`. | Blocks and weights check their box (`layers::box_hits`, 0.2 mm touch allowed; catalog `box`); a refusal's hint says the room the kind needs. Test `a_box_part_spawns_resting_on_what_it_touches`. |
| #39: aiming a tool click took guesswork: no world → screen conversion, and `editor.pick {screen}` said only what was hit. | `editor.tool {at, layer}` clicks where a world point is drawn (reply: `clicked`); `editor.pick {screen}` adds the world point `at` and the tool's `aim`; `editor.pick {pos, layer}` adds `screen`. Test `an_agent_aims_tool_clicks_with_world_points`. |
| #40: a motor at speed 0 did not hold: a parked wheel crept 0.2 rad under a hoist (the crane slid 1.9 mm), a parked drum let 1.8 mm of rope out. | A parked motor (on, speed 0) holds the angle it stopped at (then a spring, `HOLD_GAIN`; since #56 a fixed joint), and a rope's joint is rewritten only when its length changes by more than 10 µm, so a still machine sleeps. Tests `a_parked_motor_holds_its_part_still_under_a_load`, `a_parked_motor_turned_by_hand_holds_its_new_angle`. What is left: #47. |
| #41: a Motor tool click made a motor that ran at once (3 rad/s, 0.2 N·m): a crane drove off on Start. | Motors made by pointing start parked (`build.axle`'s `speed` defaults to 0); the note says to run them in the Motors panel. |
| #42: a screw from a Fix click 1.9 mm off the edge of the part behind was reported where the click was, outside that part. | The screw goes where it passes through both parts (the nearest such point within a pin's radius). Fixing two parts that turn on each other is refused (it would stop the axle). |
| #43: the status line kept "undone" through 400 ticks of running. | Notes go 180 ticks into a run (`NOTE_TICKS`). Test `a_note_goes_away_once_the_world_runs_past_it`. |
| #44: in screenshots the selected rope's outline started at the drum's centre (the rope leaves its rim), turned wheels had square outlines, the toolbar read "1.00x Speed 14.67 s", and the Motors panel grew with each motor. | The rope outline follows the drawn rope, round parts get round outlines (test `the_overlay_outlines_ropes_as_drawn_and_round_parts_round`), the time comes before the "time speed" slider, the Motors panel has one compact `< Stop > Free` row per motor, and a drum has eight flats so it is seen to turn. |
| Open #32 (runtime): no way to watch a metric on every tick from the control plane: finding the one tick in which a dropped part was 1 mm inside another needed a Rust test, since `script.eval` cannot step and stepping tick by tick over MCP costs a round trip each. | Code mode (`run` / `agent.run`, docs/systems/agent.md): a Luau program steps tick by tick (`gv.step(1)`, or `gv.step_until(fn, max_ticks)` with a predicate checked after every tick), calls any method between ticks and returns the min/max and the tick, in one round trip. The real-engine session runs its whole gear-train build (279 requests by calls) as one `run` with the same state hashes, native and wasm (`tools/agent/engine_e2e.py`). |
| #49 (code mode): `print(t)` in a program showed `table: 0x...`, and there was no JSON helper. | `print` shows tables as compact JSON in programs; `gv.json(v)` everywhere (agent.md, scripting.md). Test `print_shows_tables_as_json_and_gv_json_encodes_values`. |
| #50 (code mode): an API error inside a program pointed at `rpc.discover {"method":...}` (a control-plane call) and carried a 50-line JSON schema. | Programs see `help("m")` in hints and the method's Luau declaration (`data.declaration`) instead of `params_schema`, inside `rpc.batch` replies too. Test `errors_in_programs_point_to_help_and_quote_the_source_lines`. |
| #51 (code mode): an error in a helper defined by an earlier program named `run#1:3` but not the text there. | `data.source_lines` quotes every line the error points at (the VM keeps the latest 256 programs' sources). Tests `errors_in_programs_point_to_help_...`, `errors_quote_only_the_sources_still_kept`. |
| #52 (code mode): no way to time anything in a program (`os` is gone). | `os.clock()`: wall seconds since the program started (timing only; agent.md says it breaks determinism if used to decide). Test `os_clock_times_a_program_and_the_rest_of_os_is_not_there`. |
| #53 (code mode): `help("render.screenshot")` said 16..8192 a side and offered `path`, which programs may not use. | Its declaration adds what programs may ask (16..=1280, at most 16, no `path`). Test `help_for_screenshots_states_what_programs_may_ask`. |
| #54 (code mode): `help()` declarations had no return types, so a program guessed result shapes (`entity.spawn{...}.entity`) from the summary or a first call. | `MethodSpec::returns::<R>()` declares a method's result (`result` in `rpc.discover {method}`); `help()` turns it into the Luau return type, one documented field a line. The entity, sim, snapshot, physics, scene and build groups (57 methods) declare theirs; a typed handler must return its R (checked at registration), and JSON replies are checked in debug builds (`gv_core::conform`). Tests: `every_method_returns_what_it_declares` (apps/gravivarg `api_results`: each method called with its example, the reply checked field for field), `help_declares_what_methods_return`, `results_become_return_types`. |
| #55: an untagged-enum param error said only "data did not match any variant of untagged enum RopePoint", with the whole schema. | `parse_params` tries each form and names the closest (the one that fails deepest) and every place it fails: "`from` fits none of the 2 forms of RopePoint; the closest is form 2 (...), which fails at from.entity: unknown field `entity` (known: at, body)", with `data.form`/`forms`/`path` and `data.closest`, that form's schema (a Luau type in programs). `RopePoint` now refuses unknown fields. Tests: `untagged_enum_errors_name_the_closest_form` (gv_core), `a_rope_point_that_fits_no_form_names_the_closest_one`, `a_value_that_fits_no_form_names_the_closest_as_a_luau_type`. |
| #56: a parked motor did not hold in the code-mode crane retest: the wheels crept at ~0.195 rad/s under the load, the same whatever `max_torque`, and the crane slid 18.7 mm in 300 ticks. | `build.motor` re-parked the motor on every call: a read (`build.motor {anchor}`), a new `max_torque` or speed 0 again moved the hold to the angle the load had pulled the part to, so calls every tick let the solver's small slip each tick add up (reproduced: 0.086 rad in 300 ticks at scale 10, 0.83 rad at scale 1; the motor never neared its limit, hence bit-identical runs). A motor that stays parked now keeps its hold; one that becomes parked holds where its part is (workshop.md "How to park"). Test `reading_or_reparking_a_parked_motor_keeps_its_hold` (same hash as a crane left alone). The retest's own 18.7 mm run made no `build.motor` calls: the hold was a spring (`HOLD_GAIN`), the load kept the wheels 0.02 rad off it, and rapier solves friction only in the sweeps after the bodies move, where the spring still asked the wheels to roll back (0.2 rad/s), so the crane rolled in those sweeps on wheels that stayed put, and never slept (reproduced: -18.71 mm; a torque limit far from reached, hence bit-identical). A parked motor now locks its part with a fixed joint at the hold: 0.01 mm in 300 ticks, it sleeps; the documented crane moves 0.09 mm while hoisting (was ~1 mm), and the scale-1 skid on held wheels (22 mm) is gone. `max_torque` limits only a running motor (workshop.md "Motors"; physics.md Known limits). Test `a_crane_parked_with_its_load_hanging_stays_put`. The crane golden changed. |

## Open: engine API (gv_core and plugins)

Items 1–5 are fixed (see the Fixed table).

## Open: engine runtime (gv_engine, gv_platform, gv_render, gv_physics)

6. ~~**Node engines cannot see environment variables.**~~ Fixed (see the table above): node's
   `GV_*` variables are copied into `std::env` at startup, and no launch puts the token in argv.
7. ~~**`engine.mode.args` echoes `--control-token=<token>`.**~~ Fixed (see the table above):
   `EngineConfig` redacts the token in `args` at startup.
8. ~~**No "content booted" signal.**~~ Fixed: loading gates (`App::add_loading_gate`;
   `"assets"`, `"boot"`) count from `Engine::new`, `sim.step`/`sim.step_until` are refused
   while any gate holds (BAD_STATE, hint `engine.wait_ready`), `engine.mode` shows
   `loading_gates`, the deferred `engine.wait_ready` replies once content is in, and gv-mcp's
   `engine_launch` waits for it (the showcase's async colliders made this real natively too).
9. ~~**Every node call costs a frame (≈16 ms p50 vs 0.5 ms natively).**~~ Fixed (see the table
   above): each control message wakes the node engine.
20. **A CCD body is stopped by the body it is jointed to** (gv_physics, found building the
    workshop hands). rapier's CCD sweep honours collision groups and the pair-filter hooks but
    not joints with `contacts_enabled: false`, and it takes the other body at its end-of-step
    pose. A `ccd: true` hand carrying a rod was clamped against the rod every step (the rod
    sagged 6 cm, its velocity said 1.4 m/s, its position did not change). Worked around in the
    game: a hand is a bullet only while it holds nothing (`hand.rs`, test
    `a_held_part_never_stalls_the_hand`). Proposal: let `layers::LayerHooks` also refuse pairs
    joined by a contact-disabled joint (the hook needs the joint set, and jointed colliders need
    `ActiveHooks::FILTER_CONTACT_PAIRS`), with a gv_physics test of a bullet pulling a jointed
    body. Since #28, `physics.RigidBody.soft_ccd` covers jointed bodies (it honours such
    joints); the bullet sweep itself is unchanged.
21. ~~**`physics.body`'s collider `aabb` is loose for rotated compound shapes**~~ Fixed (see the
    table above): the box is merged part by part; `gv_physics::collider_box` gives it for a
    collider that is not spawned yet.
22. **The state hash includes the device** (gv_engine input). `input.State.viewport` follows the
    window, so the same calls on a 1280×633 browser canvas and on a nogpu engine (1280×720) give
    identical worlds (every entity and component equal) and different `snapshot.hash` values.
    Workaround: compare `world.query {include: ["*"]}` dumps, or use equal viewports. Proposal:
    a hash scope without device resources (what netcode has to compare anyway), e.g.
    `snapshot.hash {scope: "shared"}`; decided with the netcode design.
23. ~~**No rope / distance joint**~~ Fixed (see the table above): `physics.Joint` kind `rope`.
26. **Layer queries walk every body, and each caller syncs first** (gv_physics `layers::*`,
    `sync_world`): about 0.4 ms per `sync_world` and 0.3 ms per `blockers` with 1000 bodies in
    the dev build, so a game check that tries many poses or spots adds up (workshop.md, Known
    limits: the game bounds it with four actions per hand and tick). Proposal: answer
    `circle_hits` / `blockers` from rapier's broad phase, and let `sync_world` skip when no
    physics component changed since the last sync.
27. **Reads that sync change the state hash between ticks** (gv_physics `sync_world`, called by
    queries and by refused checks): with component changes pending, `snapshot.hash` before and
    after such a read differ; the next tick brings both to the same hash in the case tried (a
    rod, a pin and a gear spawned at tick 0, two refused `build.snap`). Not verified: whether an
    early sync can change rapier's handle order (and so the world) when entity slots were
    reused in between. Proposal: decide it with the netcode design (hash at tick boundaries
    only; a test that a local-only read never changes the hash after the next tick).

32. ~~**No way to watch a metric on every tick from the control plane**~~ Fixed by code mode
    (see the table above). (gv_core `sim.*`).
    Finding the one tick in which a dropped part was 1 mm inside another needed a Rust test:
    `script.eval` cannot call `sim.step`, `sim.step_until` takes one component pointer, and
    stepping tick by tick over MCP costs a round trip each. Proposal: `sim.step {ticks, watch:
    [{method, params, pointer}]}` returning the min/max of each watched value and the tick it
    occurred at (or `step_until` on a method result).
33. **Physics limits left after #28** (gv_physics, workshop): `substeps` stops at 8; a hard hit
    still squeezes light parts 1–4 mm for one to three ticks; a gear dropped from 30 cm rolls
    about 4 cm; a body many times heavier or stronger than what it presses on squeezes it while
    it presses. Proposal, if it matters in play: a contact-modification hook that caps the
    approach speed of light parts, or per-body solver sweeps.
34. **The showcase scene still runs the old settings** (`sandbox.scene.json`: 8 solver
    iterations, 1 substep, 30 Hz contacts, perforated colliders). Its machine is jointed and
    its loose parts only settle on a bench, so its tests pass; parts thrown around in it would
    interlock as they did in the workshop. Proposal: give it the workshop's settings and
    re-record its hashes (physics.md "Game hashes").
35. **A hand's pull is one velocity change per tick** (apps/gravivarg `hand::drive`): at full
    force that is 0.83 m/s at once, a small blow every tick. With 8 substeps the parts under
    the hand stay out of each other, but the hand ends each tick up to 1.5 mm above what it
    presses, and a held 2 g screw is 0.3 mm inside the bench while pushed. Proposal: a
    `physics.Force` component (a force kept over all substeps of a tick) and the hand's spring
    applied through it.
36. **Bodies spawned inside each other make a tick arbitrarily slow** (gv_physics). The game's
    `build.spawn` checks for room and its `force` goes into 8 bodies at most, but the generic
    `entity.spawn` / `scene.spawn` put any number of bodies on one spot: in the workshop 60
    gear prefabs cost 1.7 s a tick in the dev build and 300 end the tick in a rapier debug
    assertion (caught; `snapshot.load` recovers). Proposal: a per-step budget in
    gv_physics (count the narrow-phase pairs of a step, and above a limit pause with a
    structured error naming the densest spot instead of running the solver).
37. **Between ticks the physics state depends on which calls synced it** (gv_physics).
    Component edits made through `entity.*` / `scene.*` wait for the next sync (a tick, a
    mutating `physics.*` call, a `build.*` call). A sync puts new bodies into rapier in entity
    order, so a sync between two spawns changes the handle order when the second one reuses a
    lower entity index: a refused `build.spawn` between two `entity.spawn` bodies gives other
    hashes for good (workshop.md Known limits), and a read-only `physics.query_circle` does
    not find a body spawned since the last tick. The game's `build.*` calls now sync what they
    change, which closes it for parts made by them. Proposal: sync after every mutating API
    call made between ticks (a hook in gv_core's dispatch, so nothing is ever pending between
    calls); it changes the hashes of sessions that reuse entity indices between ticks.
45. **API clicks and picks go through the UI's windows** (apps/gravivarg `editor.tool {click}`,
    `editor.pick {screen}`): the crane agent clicked a wheel under the Motors panel, where a
    mouse would have hit the panel. Proposal: ask gv_ui which window covers the point and refuse
    the click with `covered_by` (hint: `at` aims at the world point, or close the panel).
46. **The Motors panel still covers the scene's lower left** once there are several motors
    (one row each, anchored bottom left). Proposal: dock it beside the scene, or let the camera
    keep the scene clear of docked panels.
47. **One solver iteration: motors lag under load** (workshop). Rows solved after a motor
    (screws, axles) still pull the bodies back into place, so a motor's turn falls short of its
    speed far below its torque limit: the crane's drum at 3 rad/s turns 3.9 of 4.5 rad in 90
    ticks at scale 10, 0.94 rad at scale 1, where the 40 g load comes up 2 mm. Eight sweeps
    (`num_internal_pgs_iterations`): 2.7 rad, load up 19 mm; four iterations: 3.4 rad, 26 mm
    (workshop.md Known limits). The parked crane's skid on held wheels at scale 1 (22 mm in
    300 ticks) was #56's spring hold and is gone with the lock. Proposal: more sweeps or
    iterations for joints only, measured against the stability tests and the goldens.
48. **The default engine moves to the one launched last** (gv-mcp): an agent saw "calls without
    engine now go to e16 (before: e15)" for an engine another session had left running, and
    passed `engine` on every call. The note now says when the engine calls went to before is no
    longer running. Proposal: each client's default is the engine it launched last.
57. **`build.state` reports `fasteners: 0` while the world has 11 `build.Fastener`
    entities** (workshop, crane retest). Proposal: count what `build.Fastener` holds, and test it
    against `world.query`.
58. **A slack rope is drawn taut and from the drum's centre** (workshop rendering; #44 fixed only
    the selection outline). Proposal: draw the rope along its slack (a catenary or a sag through
    the length) from the rim tangent.
59. **The Motors panel shows 0.01 rad/s as "0.0"** (workshop UI). Proposal: two decimals below 1,
    or the unit's significant digits.
60. **Screenshots in programs cannot hide the panels or aim the camera** (render / workshop):
    the crane agent's shots had panels over the machine. Proposal: `render.screenshot {ui: false,
    view: {center, size}}` (the camera only for that shot).

## Code-mode retest (December 2026)

A fresh agent rebuilt the workshop crane with `run` only, after the call-by-call baseline:

| | Call by call | Code mode (`run`) |
|---|---|---|
| Engine round trips | 61 tool calls | 15 `run` calls (2 failed) of 38 tool uses |
| Tokens | 185k | 177k |
| Wall time | 364 s | 505 s |
| Crane works | yes | yes |

Caveat: the code-mode agent read the answer section of the brief by accident, so the comparison
favours it. The programs moved the round trips into Lua, but the tokens went to reading
declarations and screenshots (6.9 MB of replies, mostly images), and two programs failed on
errors that #49–#55 address. What it ran into is #49–#60 above.

## Open: build and tooling (tools/xtask, tools/gv_cook)

15. ~~**`cargo xtask cook` with no arguments prints gv_cook's usage and exits 0**~~ — fixed:
    gv_cook defaults to `cook`, so a bare `cargo xtask cook` (or one with only options) cooks
    and rewrites `packages/`; use `cargo xtask cook check` for a read-only check (CLAUDE.md lists
    both).
18. ~~**The MCP `screenshot` tool is slow at 1280×720 in dev builds**~~ — fixed (see the Fixed
    table): Fast compression for the display copy and gv-mcp at opt-level 2.
24. **The agent e2e scripts leave their temp directories behind** (`gv-engine-e2e-*`,
    `gv-mcp-e2e-*` under `$TMPDIR`; 83 directories, 540 MB on this machine). Proposal: remove
    the work directory on success in `engine_e2e.py` / `mcp_e2e.py`.
25. **`mcp_e2e.py` "attach_node" failed once in four runs** on a busy machine: the node echo
    engine had not exited 5 s after `control.quit`. Proposal: wait longer, or find why the node
    process lingers.

## Open: docs outside this change

16. ~~**docs/systems/engine.md quotes old golden hashes**~~ — fixed at the integration merge:
    engine.md quotes the current e2e goldens (native == wasm) and its headless limits describe
    the Metal offscreen path (`--screenshot` exits 3 only when no GPU is available).
17. ~~**docs/systems/persistence.md mentions `sim.hash`**~~ — fixed: it now says `snapshot.hash`.

## Open: asset bundles (December 2026)

What got in the way while building bundles (docs/systems/bundles.md) and the clockwork use case
(tools/agent/clockwork/, `tools/agent/bundle_e2e.py`).

61. ~~**A wasm test binary that did not use downloads failed to link**~~ — fixed: `undefined
    symbol: gv_bundle_fetch` in `cargo wtest -p gv_script`, because the fetch glue was always
    referenced and only binaries that link `crates/*/js/*.js` provide it. Downloads in wasm are
    now opt-in (`bundle::net::enable_web_downloads()`, gv_engine calls it); without it a
    download fails at once with `unsupported` and a hint. Test `wasm_downloads_are_opt_in`.
62. ~~**`--bundle=<file>#sha256=<hex>` exited 4 under node**~~ — fixed: the "is it a file?"
    check looked at the path with its `#sha256=` pin, so wasm took it for a URL. Tests in
    `export_to_file_and_import_from_file` and `golden_engines_boot_with_a_bundle_file` (node).
63. **The gravivarg MCP server timed out at connect in this session** (CONNECT_TIMEOUT after
    30 s: gv-mcp builds the engine on first use while other sessions held the cargo lock). The
    use case drove gv-mcp through `tools/agent/gvmcp.py` instead, the same tools. Proposal:
    gv-mcp answers `initialize` before it builds anything (it may already) and builds on the
    first `engine_launch`; or `.mcp.json` points at a prebuilt binary.
64. **Lua cannot read a bundle's data files** (JSON tables, text): `bundle.read` and
    `assets.read` are host methods, refused in hooks. A machine's tuning table has to live in
    its code or in prefab vars. Proposal: a read-only `gv.read(path)` for the script's own
    package (the hook budget counts the bytes).
65. **No image textures**: the renderer draws procedural `pm/` materials only, so a bundle's PNG
    (the clock's dial) is carried and documented but not drawn. Proposal: a `pm/image?src=` material
    (or a decal component) that samples a package image, cooked to a GPU texture on load.
66. **No Lua-declared components**: a mod's state lives in `script.Script` vars of the entities
    it drives; assets.md still mentioned "Lua-declared mod components" (fixed in this change).
    Proposal: `gv.component{name, schema}` for mods, by name under the mod's package.
67. ~~**`bundle.export` warned about a scene that was in the bundle**~~ — fixed: the reference
    lint took the period ending a sentence ("... --scene=clockwork:/scenes/clock.scene.json.") as
    part of the path. Test `a_reference_at_the_end_of_a_sentence_ends_before_the_period`.
68. **Shared cargo target dir: builds of several sessions queue on one lock** ("Blocking waiting
    for file lock on build directory"), so a one-crate test took minutes while another session
    built wasm. Proposal: none without more disk (the rule is one target dir); run long builds in
    the background and batch test runs.
69. **Two test runs at once (two sessions, one target dir) break each other's tests**: gv_assets
    integration tests write fixed directories under `CARGO_TARGET_TMPDIR`
    (`tmp_dir("gate_corrupt")`), so a second `cargo xtask check` running at the same time
    rewrote and deleted them; `gate.rs` failed 3 tests ("No such file", a corrupt fixture read
    as ready) and passed alone. Proposal: `tmp_dir` adds the process id and removes the
    directory when the test ends (a guard), so runs never share files and nothing accumulates.
70. ~~**`ui_load_reads_edited_and_new_panel_files` (gv_engine e2e) fails under CPU load**~~ —
    fixed in the test: it failed 2 of 5 runs of the whole e2e binary while a wasm build ran, and
    passed alone. `ui.load` re-reads a panel with `Assets::reload`, which for a
    `Priority::Normal` entry reads on an IO thread; the test then ran 5 frames without waiting,
    so a slow thread left the old text. It now steps frames until the text is the one it waits
    for, a minute at most. `ui.load` itself is as it was: its reply still comes before the
    re-read lands (an agent that edits a panel reads `ui.tree` a frame or more later).
71. [fixed `4c8a1db`] ~~**A refused physics call changed the state hash**~~ — fixed for `physics.apply_impulse`
    and `physics.set_velocity`: rapier marks a body as modified (a list that is serialized with
    the world) the moment it is borrowed mutably (`bodies[h]` on a `&mut` set, `get_mut`), so a
    method that took `&mut` before validating left a refused call visible in the hash, though
    nothing moved. Read through a shared borrow until the call is certain to go through. Tests:
    `apply_impulse_refuses_an_impulse_that_overflows_the_velocity` (tests/api.rs).
72. [open] **A huge finite velocity vanishes without a word**: a dynamic body at about 3e38 m/s is
    back at zero velocity after one step and is not quarantined (only a non-finite state is).
    Seen while looking for a way to quarantine a body through the API; no API path produces a
    non-finite body any more (`physics.apply_impulse` refuses the overflow), so tests write an
    infinite `physics.Velocity` from Rust. Proposal: find where rapier's solver drops it and
    either quarantine such a body or hold `physics.apply_impulse` to `MAX_SPEED` like
    `physics.set_velocity` (today it only refuses a result that is not finite, because tests
    and tools use impulses up to 1e30 N·s on purpose).
73. [open] **"Async IO" tests that swap the backend after the engine is built read almost nothing
    asynchronously** (gv_assets / gv_engine tests): `Engine::new` mounts the packages and
    preloads every scene, prefab, script and collider through the default synchronous backend
    before the game closure runs, and `Assets::set_io_backend` keeps what is cached. Counted on
    the workshop content: after the swap only `index.json`, the manifests and the meshes went
    through the asynchronous backend, so a test written that way (the `AsyncFs` pattern of
    crates/gv_engine/tests/loading.rs) passes with content that is already there. Found while
    testing that the part catalog is complete before the first tick: the scene's placeholders
    were never seen waiting. apps/gravivarg/tests/catalog.rs replaces the `Assets` by a new one
    (`Assets::with_backend`, an empty cache, as `gv_engine::build_app` does for the browser)
    and holds the kind files back. Proposal: a test helper in gv_engine that builds an engine
    on a given backend from the first read on (or `EngineConfig` taking a backend), and the
    loading tests moved onto it.
74. [partly fixed `87e2440`; open] **A system that kept derived values right had to look at everything every tick** (gv_core):
    the ECS had no change detection, and the plain way to read (`World::get::<T>(e)` per entity
    and component) looks the column up in the registry and borrows its `RefCell` on every call.
    The game's `body.apply` (121 bodies × 4 components) cost 0.096 ms per tick that way, 11 % of
    the rover's tick in the test profile; borrowing each column once took it to 0.011 ms, still
    over its 1 % budget. Fixed in part: every column and resource now has a **write version**
    (`World::store_version::<T>()`, `World::resource_version::<R>()`, ARCHITECTURE.md §4), so a
    system skips its pass while nothing it reads was written (0.002 ms). Not runtime state the
    simulation may depend on: only for skipping work whose result would be the same. Still
    open: `build.follow` and `build.prepare` are written the per-entity way (8.9 % and 5.9 % of
    the rover's tick, 37 % and 26 % with 85 ropes; `GV_PERF_SYSTEMS=1 cargo test -p gravivarg
    --test perf -- --ignored --nocapture perf_body_apply` prints the table). Proposal: column
    borrows there too.
75. [open] **Structs take serde's positional form everywhere** (gv_core): a component, a resource or
    the params of a method written as a JSON array is read field by field in declaration order,
    so `entity.set {components: {"body.Body": []}}` is an accepted (default) body and
    `["steel", 2e-6]` one of steel with that volume. Harmless (every field is still checked),
    but it is a second, undocumented spelling that `deny_unknown_fields` does not close, and it
    surprised a hostile-input test that expected `[]` to be a type error. Proposal: refuse a
    sequence where an object is declared, in gv_core's deserialize entry points (`set_dyn`, the
    params adapter).
76. [open] **A refused entity id is echoed whole** (gv_core): `{"entity": "<10 000 characters>"}`
    gives an INVALID_PARAMS whose message repeats the string (10 068 bytes). An agent that
    sends a wrong value by mistake gets it back in its context. Proposal: clip echoed values
    in param errors (the body plugin clips what it quotes to 80 bytes).
77. [open] **A sound is known only by its peak, rms and hash** (gv_audio): `audio.render_offline` says
    how loud a sound is and whether it changed, not what it is. Showing that a thud is lower
    than a clank, or that a shatter lasts longer than a clink, took an FFT, a spectral
    centroid, a zero-crossing rate and an audible length written into `tests/audio.rs`, which
    an agent that drives the engine through MCP cannot reach, and nobody on such a job can
    hear. Proposal: `audio.analyze {sound}` returning `{duration_s, audible_s, peak, rms,
    centroid_hz, zero_crossings_hz}`, computed with `dmath` so the numbers are the same
    natively and in wasm.
78. [open] **What a synth costs is measured outside the engine** (gv_audio): the only way to time a
    render is `cargo run -p gv_audio --release --example mixer_bench`, a release profile
    (258 MB) built for one table on a machine short of disk. The cost is paid on the main
    thread at the first play (the largest shatter: 46 ms) and nothing reports it there.
    Proposal: `audio.sounds` and `audio.load` report `render_ms` for each sound (runtime state,
    never hashed), and `perf.stats` counts it.
79. [open] **A threshold on every body costs about 5 % of the physics step** (vendored rapier,
    gv_physics): since the `effect` plugin every dynamic body has an `impact_threshold`, and
    rapier walks every touching pair that asks for force events in every substep (two
    collider lookups and a sum of the pair's impulses, whether or not anything is near the
    threshold). Measured: +3.0 to +6.8 % of `physics.step` on the rover scene, +4.6 to
    +5.4 % with 85 ropes falling, by the medians of five runs
    (`perf_the_thresholds_of_the_bodies`, which asserts under 8 %; effect.md, "Cost"). The
    stage's budget was 3 %. Proposal: keep the pair's effective threshold with the contact
    pair when it is created or a collider changes, and add up a pair's impulses only for
    pairs whose manifolds carried an impulse in the substep.
80. [open] **`physics.Impact.impulse` is only a part of a slow hit** (gv_physics): the step before
    the one that passed the threshold and the tick after the report are not in it, and a hit
    whose two steps both stay under the threshold is no impact at all. The `effect` plugin
    now adds the two missing parts itself (effect.md, "Impacts": the whole hit; 90 slow hits
    weighed at 0.93..1.11 of their speed, where 15 were at 0.43..0.77), at the price of a
    walk over the awake bodies in every tick (`effect.motion`: 2.4 µs for 89 bodies, which
    puts the effect systems at 1.2 % of the rover tick, over their 1 %), and it cannot hear
    what was never reported (1 of 100 hits at 0.13 m/s; effect.md, "Known limits").
    Proposal: gv_physics reports with an impact the speed the pair closed at when their
    contact began (it has the bodies in hand before the solver brakes them) and judges a hit
    by the impulse of its first two steps; then the game needs no memory of its own.
81. [open] **A motor pin runs as soon as it exists** (build): `build.use` on a motor item makes a pin
    that is on at 3 rad/s. A rover "put down" for a test of silence drove into the wall and
    kept making noise until its pins were turned off with `build.motor {on: false}`. Nothing
    is wrong with the default. Proposal: the reply of `build.use` says `on` and `speed`.
82. [open] **Table files report a wrong type by line and column, not by field** (body, effect): the
    files are read with serde_json, so `"volume": "NaN"` is `invalid type: string "NaN",
    expected f32 at line 1 column 62`: an unknown or repeated key and a number out of range
    are named, a value of the wrong type is not. Proposal: read tables through `serde_path_to_error` (or the engine's own
    walker) so the reason says `effects.impact_glass.sound.volume`.
83. [open] **`body.info.mass` and `physics.MassProps.mass` differ by an ulp** (body): the info reads
    the physics world's mass (through f64), the component holds the f32 that was written. A
    test that compares a derived number exactly (the impact threshold, 3.5 × 9.81 × mass)
    has to take the component. Proposal: say which one a field is in the schema doc of
    `body.info`, or report both.
84. [open] **The audio counters are in `audio.status`, there is no `audio.stats`** (gv_audio): every
    other subsystem that counts has a `*.stats` (`world.stats`, `perf.stats`, `effect.stats`).
    Proposal: an alias, or `voices` and `max_voices` in `perf.stats`.
85. [open] **The "no behaviour changed" gate also digests copies of the state it excludes**
    (process): the gate of a stage that adds state compares every state hash of the tests in
    parts and leaves out the components that are allowed to change. Tests whose Luau scripts
    copy those components (or a method's reply, or a signal's data) into script variables
    put the allowed change back into "everything else": 335 of 12 094 hashes in stage 2, all
    in seven tests of tests/body.rs and tests/body_state.rs. It took two extra runs with
    edited test scripts to show that nothing else differed. Proposal: the brief of such a
    stage names those tests, or the digest hook also leaves out `script.*` variables of the
    tests' witness scripts and compares them as JSON without the new keys.
86. [open] **Shares of the tick are measured with the game's own code unoptimized** (tests/perf.rs):
    the test profile builds dependencies (rapier) at opt-level 3 and the game crate at 0, so
    a budget like "effect systems under 1 % of the tick" is judged against a physics step
    that is optimized while the systems are not (1.2 % on the rover scene since the effect
    systems remember how the bodies move; a lookup of a store or a runtime resource by type
    is 90 ns there, a lookup in a map of ten names 110 ns). Proposal: a `perf` profile that
    optimizes the game crate too, or state budgets for that profile.
87. [open] **`assets.reload {force: true}` answers before its reloads are done** (gv_assets): the
    reply is `{reloads_started: n}`. Only Critical files are read at once (on sync
    backends); the others go through the IO queue over the next frames with the old data
    visible until then, so "reload, then look" can see what was there before.
    `assets.reload {path}` waits for its file (not on the web backend). Proposal: the reply
    names what is still being read, or `engine.wait_ready` waits for it.
88. [open] **A script that keeps the voice id of `audio.play` keeps a number that depends on the
    frames** (gv_audio, effect): voice ids come from one counter, and since stage 2 the frames
    start voices of their own (the effect sounds). Same world, same script: voice 11 with a
    frame per tick, voice 1 without frames, and two state hashes when the script stores it
    (tests/effect_state.rs, `a_script_that_plays_a_sound_sees_no_frames_unless_it_keeps_the_voice_id`).
    audio.md already says the replies are host state and must not be kept or branched on, but
    nothing enforces it, and for lockstep play it has to hold. Proposal (with the networking
    work): a hook gets a constant reply from `audio.play`, as it does from `effect.emit`, and
    stops its sounds by a name it chose instead of the id.
89. [open] **The goldens cannot see what differs between backends** (gv_gfx tests): a golden compares
    Metal with Metal, within 8/255 on 1 % of the pixels. The sprite quads first ended half a
    pixel outside a dot's rim, so the outer pixels of its edge were cut by the quad and
    multisampling dimmed them by its sample pattern: invisible in every native test and
    picture, 41/255 between Metal and WebGL2 along thin beams (the GL picture is flipped, so
    its pattern is mirrored). Only the comparison by hand of a headless-Chrome screenshot with
    a native one showed it (fixed in the same change; test
    `a_dot_s_edge_does_not_depend_on_the_multisampling`). Proposal: `cargo xtask golden --web`
    renders the golden scenes in headless Chrome and compares them with the Metal goldens
    (largest difference, share over the tolerance), with its own tolerance for mesh edges
    (they differ by up to 79/255 on 0.16 % of a 640×480 picture today).
90. [open] **Two pictures can only be compared outside the tools** (gv-mcp, xtask): `screenshot` saves
    PNGs under `.gravivarg/shots/`, and `gv_gfx::Image::compare` / `diff_image` know how to
    compare them, but nothing an agent can call does: the largest per-channel difference and
    the share of pixels over 8 came from a Pillow script written for the occasion. Proposal:
    `cargo xtask img diff a.png b.png [--tolerance 8] [--out diff.png]`, or a gv-mcp
    `compare {a, b}` tool that returns the numbers and the diff picture.
91. [open] **A program for `run` cannot come from a file** (gv-mcp): the same 60-line Luau program
    had to build the same scene in a native and in a web engine, and again in both after the
    engines were rebuilt: four pastes of the whole text. Proposal: `run {file}` (a path under
    the project root; the engine still gets the text), so a session keeps its programs next
    to its notes and two engines provably ran the same one.
92. [open] **Item 60 again: the workshop's panels are in every screenshot**, also with
    `--scene=none`, and a picture comparison needs them gone. What works today, from a
    program: `for _, p in ipairs(ui.list{}.panels) do ui.show{name = p.name, shown = false} end`.
    Proposal: item 60's (and 117's) `render.screenshot {panels: false}`.
93. [fixed `b326963`] ~~**`shot` ignored arguments it did not know**~~ — fixed: a bench loop passed
    `"--sprites 1000"` as one argument (zsh does not split an unquoted variable), and `shot`
    timed the default showcase five times without a word; only "sprites 0" and "24 draws" in
    the output gave it away. An unknown argument or an option without its value is now an
    error (exit code 2) that lists the options.
94. [fixed `b326963`] ~~**render.md's first known limit is out of date**~~ (docs) — fixed: it said "WebGL2 is
    compile-checked only ... has not yet been run in a browser", while `cargo xtask web
    --smoke` and `engine_launch {mode: "web"}` run it in Chrome every day. The limit now says
    what is true: the goldens are Metal-only.
95. [fixed `7d9f4ec`] ~~**A voice that was fading out jumped back to full level when it was stopped again**~~
    (gv_audio mixer) — fixed: `Cmd::Stop` with a shorter fade than the one in progress
    restarted the fade from level 1 (`audio.stop {voice, fade: 1}` and then
    `audio.stop {all: true}`: a step of up to the whole level). Found while reading
    `stop_slot` for the fades of held loops, which are stopped by somebody else now and then.
    A second stop now goes on from the level the fade has, at the steeper of the two slopes
    (test `a_second_stop_goes_on_from_where_the_fade_is`, which failed with "it went on from
    0.2505 at 0.5").
96. [open] **Nothing an agent can call says what a sound is** (gv_audio): `audio.render_offline`
    returns peak, rms and a hash. Whether a loop has a seam, where its power is, what
    frequency it has or whether it clicks takes a test with its own FFT: `tests/audio.rs`,
    `tests/impact_kinds.rs` and now `tests/measure/mod.rs` each carry one (the first two were
    left as they are). Proposal: `audio.render_offline {measure: true}` (or `audio.measure
    {sound}`) that adds the spectral centroid, the zero crossings, the largest step from one
    sample to the next and the levels of 20 ms windows; and the two older test files use
    `tests/measure`.
97. [open] **gv_audio is built without optimization in tests** (opt-level 0 for workspace members):
    a measurement that is quadratic by mistake over 3 s of audio ran into the ten-minute
    limit instead of finishing in a second, and `tests/impact_kinds.rs` takes 33 of the 38 s
    the crate's tests take natively and 36 of the 49 s they take in wasm. Proposal: `[profile.dev.package.gv_audio]
    opt-level = 1` (and the same for the test profile), as the dependencies have 3.
98. [open] **The pitch of an ordinary voice steps** (gv_audio mixer): `audio.set_voice {pitch}`
    changes the pitch at the next 256-frame block, at once; only voices of held loops glide
    (20 ms). Making every voice glide changes `GOLDEN_RENDER_HASH` (its scene changes a
    pitch), so it was left. Proposal: a `glide` on `audio.set_voice`, default 0.
99. [open] **A system that holds a loop has to know two orders** (gv_audio): it must be a Frame
    system (a tick system lets go in every frame without a tick) and run before
    `audio.update` at -900, which is before every Frame system at the default order 0 (after
    it, the hold is heard a frame late). Nothing checks either. Proposal: a named constant for
    the order (`gv_audio::HOLD_BEFORE`), and a warning, once, for a key that is held in one
    frame and not in the next more than a few times in a row.
100. [fixed `14274bf, 970dbd8`] **A drive on a part's speed finds no component** (effect / physics): the kinds of the
    catalog have no `physics.Velocity` component (physics writes velocities back only where
    one is), so `effect.Stream {drive: {component: "physics.Velocity", pointer: "/angvel"}}`
    on a gear reads nothing until the component is set on the part
    (`entity.set {components: {"physics.Velocity": {...}}}`). The stream says so
    (`effect.streams`: `drive.fault: "the entity has no physics.Velocity"`, one warning),
    which is how it was found. Proposal: the motor of stage 6 writes its speed into a
    component of its own (`power.Motor.speed`), which is what a hum should follow anyway.
101. [fixed `2cc6005`] ~~**A paused engine takes 64 `effect.emit` calls between two frames**~~ (effect, stage
    2's rule) — said where it is met: a test that emitted 600 bursts in a row found 64
    particle records and nothing that said why, because `effect.emit` answers `{emitted:
    true}` whatever happens (a script must not branch on runtime data); only
    `effect.stats.total.dropped` shows it. What works: a frame after every 64 emits. The
    summary of `effect.emit` in `rpc.discover` now says that at most 64 wait for a frame.
102. [open] **Additive sprites over a light background burn out or vanish** (gv_gfx, listed under
    render.md's limits): light is added to finished, tone-mapped colour, so the glint of a
    shattering marble was a flat white disc of 3 cm on the workshop's backboard and its
    thin additive shards could not be seen at all. The content was retuned around it (half
    the shards are alpha-blended, the glint is faint). Proposal: blend sprites into the
    linear picture before the tone map.
103. [open] **An engine in a test has no `user` package** (gv_assets): `scene.save {path:
    "user:/x.scene.json"}` fails with "package 'user' is not loaded", so a test that wants
    a scene file with a stream in it writes the JSON into a package of its own by hand.
    Proposal: a `--user=<dir>` argument the test harnesses pass, or `scene.save {to:
    "value"}` that returns the document.
104. [open] **`Engine::frame(1.0 / 60.0)` is not a frame of one tick** (gv_engine): the world's
    tick is an f32 (1/60 as f32 is a hair longer than 1/60 as f64), so a frame of 1/60 s in
    f64 is a hair short of a tick: the first one of a running simulation runs no tick.
    Tests that need "one tick a frame" (loops are held by the frames of a running
    simulation) pass `(1.0f32 / 60.0) as f64` and assert that the tick moved by one.
    Proposal: `Engine::frame_ticks(n)`, or export the constant.
105. [open] **Looking at an effect takes a program of its own**: a paused headless engine, an
    emit, steps to the age wanted, a camera moved to the place, the panels hidden (items
    60 and 92), a screenshot; times three ages, two strengths and two zooms for each of
    thirteen effects. The ignored test `look_at_every_effect` (tests/effect_look.rs,
    `GV_LOOK=arc GV_LOOK_DIR=<folder>`) makes those sheets. Proposal: `effect.preview
    {name, strength, ages, zoom}` as a control-only method that returns the sheet, so
    tuning content does not need a test binary.
106. [open] **The golden picture of the effects has the workshop's panels in it** (items 60 and
    92): tests/golden/effects_seen.png is rendered from the real path, panels included, so
    a change of a panel's layout changes this golden too. Left: hiding the panels from the
    test would be a workaround for the missing switch. Proposal: the golden uses
    `render.screenshot {panels: false}` once it exists (item 117).
107. [open] **The effect systems are measured at opt-level 0** (item 86 again): 4 096 particles
    take 1.3 ms a frame in the test profile; what they take in the game as shipped was not
    measured, because that is another build profile and the disk was short. Proposal as in
    86: `opt-level = 1` for the game crate in the dev and test profiles, so the numbers of
    tests/perf.rs are near what a player gets.
108. [fixed `aca0d77`] ~~**`render.draw` from a script's hook saw the frames**~~ (gv_render) — fixed: its
    reply had the totals of what was live, and a call over the live limit was refused, so
    a hook that drew 100 sprites in every tick for "one frame" ran with frames and was
    switched off at tick 163 without them (items expired only when a frame was extracted).
    Inside a tick the call now answers from itself alone, drops what does not fit
    (`render.stats.debug_dropped`), and "one frame" is until the next tick (render.md,
    "render.draw inside a tick").
109. [fixed `aca0d77`] ~~**Reading one number of a component wrote the whole component out**~~ (gv_core) —
    fixed: `World::get_json(e, name)` followed by a JSON pointer cost what the component
    weighs (a megabyte of a script's `vars` next to the level of its hum: 32 megabytes of
    JSON a frame for 32 driven loops). `World::get_json_at(entity, name, pointer)` writes
    out only what the pointer passes through.
110. [open] **A measured number in a document that no test holds goes out of date** (docs):
    effect.md gave 0.469, 0.563 and 0.710 for the peaks under twenty streams, the tests
    assert only "under 0.75", and the code measures 0.571, 0.549 and 0.729. Nobody can say
    when they parted: the old numbers cannot be measured again without building an old
    commit. What works: a pinned row the test compares with (`DOC_LOOPS` in
    tests/effect_loops.rs, the `GOLDEN_*` tuples). Proposal: `cargo xtask measure` that
    runs the ignored measuring tests and writes what they print into a file under version
    control, so a change that moves a number shows in its diff.
111. [fixed `aca0d77`; a proposal open] **A sprite on a part was cut in half and only a tilted camera showed it** (gv_gfx):
    the sprite tests and the first golden of the effects look straight at the layers, the
    game's camera looks 5 degrees down. Fixed in the shader (render.md, "A sprite belongs
    to the plane of its centre"); the effects have a second golden at the workshop's camera
    now. Proposal: the look tools default to the camera of the start scene.
112. [open] **A golden hash says that the state changed, never what changed** (gv_core, the
    goldens): four new kinds in the enum of `build.Fastener` changed its layout fingerprint,
    and with it 22 pinned hashes in eight files of tests, each of a world that holds a rope part.
    To show that nothing else changed took a helper that finds the fingerprint in the saved
    bytes and puts the old one back (`tests/oracle/mod.rs`, `hash_before_stage_4`), and an
    experiment with the old fingerprint forced in the registry. Proposal: next to the state
    hash a **content hash** that leaves the layout fingerprints out (`--print-hash` and
    `state_hash` both), so a change of layout alone shows as "content same, layout
    different" without a helper, and a golden can pin both.
113. [partly fixed `86ea1ed`; open] **A list from a store changes its order when something else is deleted** (build,
    editor): stores swap the last row into the place of a removed one, so the inspector's
    rows of fixings jumped when another fixing was deleted, and `build.state` lists pins and
    fasteners in that order still. Fixed where this stage touched it: `joint.list` and the
    inspector's rows are by entity (a test deletes three connectors and reads both).
    Proposal: `build.state` by entity too, or a store iterator in entity order for what is
    shown to a player or an agent.
114. [open] **JSON takes 1e39 for an f32 and makes it infinity** (gv_core, every API param): serde
    reads a number too large for `f32` as `inf` without an error (1e30 still fits), and NaN
    cannot be written in JSON at all, so "refuse what is not finite" has to be written by
    hand for every number of every method (`joint.make` takes a dozen). Proposal: a `Finite`
    number type for params in gv_core that refuses at deserialization with the field's name
    and the range, with its schema.
115. [open] **A test that undoes has to run frames** (editor): the undo history is taken between
    frames (every 6 in stasis), so `editor.undo` right after API edits in a test that never
    ran a frame goes back past all of them, and three deletes between two frames are one
    step. The reply does not say what came back. Proposal: `editor.undo` answers what it took back
    (how many entities came and went), and `editor.state` says when the history last looked.
116. [open] **Data spawned raw is not in the physics state until a tick, and a refused build call
    puts it there** (item 37 again): a dock put in as data (`entity.spawn` with a
    `physics.Joint` and a `build.Fastener`) changed the state hash across a *refused*
    `build.snap`, because the room check syncs first. The test steps one tick after building
    with raw data. The proposal of item 37 stands (sync at the end of the generic spawn).
117. [open] **A look that is wrong is found only in a picture, and the picture takes a program**
    (items 60, 92 and 105 again): a spring drawn as a thin brass line passed every test
    (length, place, angle) and, hanging beside a rope, could not be told from it. To see it
    took hiding eight panels by name (`ui.show {name, shown: false}` each), a camera moved
    by hand to the layer and a screenshot at 1280 wide; a bolt's six sides need the camera
    closer still. Proposal: `render.screenshot {panels: false, frame: [entities]}`: no UI,
    the camera fitted to what is named.
118. [open] **`build.follow` writes every part's depth and every mark every tick** (build; found
    while measuring, not made by this stage): 1.1 ms, 18 % of the tick, in a scene of 1 024
    welded blocks awake, the same before and after the stage. Proposal: follow only what
    moved (the awake bodies of the physics state) and what was made in this tick.
119. [fixed `705a7aa`; a proposal open] **A method whose verb is a Lua keyword cannot be called as the declarations wrote it**
    (gv_script, code mode): `joint.break{joint = id}` is a syntax error in Luau (`break` is a
    keyword), and `help("joint")` printed `function joint.break(p: ...)`. Fixed in the
    listing: a keyword verb is written `joint["break"]` in the declaration and its example
    (`callable` in crates/gv_script/src/agent/luau.rs, with a test); scripts use
    `gv.call("joint.break", {...})`. Proposal: a test over the registry that refuses a new
    method whose verb is a keyword unless it is on a short list, so the next one is a choice.
120. [open] **A structure made in one go is not at rest, and nothing says so** (physics, joint): a
    chain of 64 welds made between two ticks reads up to twice its static load for a second
    (workshop settings) or for more than ten (rapier's defaults): the solver cannot hold that
    many joints in series rigid, the chain gives, and gravity comes on all at once. Found
    only because a gate test wanted a chain at rest; it took damping every body, stepping
    until every link was within half a percent for a second, and taking the damping off.
    Left open for `joint.Stress` (joint.md, "No false breaks": the quiet ticks cover sixteen
    links in series, four with the defaults). Proposal: `sim.settle {max_ticks, tolerance}`
    (step with damping until the joint loads stop changing, then restore the damping), or
    joints that are made pre-loaded (a warm start from a static solve) so that a structure
    built in stasis starts at rest.
121. [open] **The solver settings of a test are not those of the game unless the test says so**
    (tests): the workshop runs 2 substeps of 8 iterations, a bare test engine rapier's
    defaults (1 of 4), and almost every number of joint.md differs between the two (a
    landing reads 3.0 or 2.3 times the load, a chain recoils or does not). The stress tests
    run everything twice (`Rig::Workshop`, `Rig::Defaults` in tests/stress/mod.rs). Proposal:
    `physics.Settings` presets by name (`workshop`, `default`) that a test engine can ask
    for in one call, and a line in the test's banner saying which it runs.
122. [open] **`build.spawn {kind: "anchor"}` makes a tool item, not a pin** (build): a test that
    wanted a pin with nothing on it had to make a hinge and take its part a layer away with
    `build.snap`. The reply says `item: true`, which is easy to miss. Proposal: the hint of
    `build.spawn` for tool kinds names what makes the thing itself (`joint.make {kind:
    "hinge"}`, `build.axle`).
123. [open] **A type error in a component does not name the field** (gv_core, `entity.set`): a
    `joint.Stress` with `"hold": 1.5` is refused with "invalid type: floating point `1.5`,
    expected u16" and no path; a range error written by the component's own check does name
    it ("hold must be 1..=600 ticks"). Proposal: deserialize components through
    `serde_path_to_error`, so every refusal carries the JSON pointer of what was wrong.
124. [open] **"Louder" has no measure in the audio API, and peak says the wrong thing** (gv_audio,
    effect): the first break sounds peaked 9 to 15 % over the hardest hit and were 2.6 to
    8.8 dB quieter than a steel hit by A-weighted level, because a snap of 30 ms has little
    energy where the ear is sensitive. `audio.render_offline` gives peak, rms and a hash;
    the A-weighting, the loudest 20 ms and the comparison live in tests/effect_sound.rs
    (`a_weighted_db`, `loudest_20ms`), and candidates were tuned with an ignored test that
    reads a JSON file (`measure_candidates`). Proposal: `audio.render_offline` returns an
    A-weighted level (or loudness in LUFS) next to peak and rms, and `effect.measure
    {sound}` measures a candidate without defining an effect.
125. [open] **A grab that grips nothing says nothing** (hand): `hand.grab` queues input, the tick
    grips what is under the hand on the hand's own layer, and a hand starts on layer 0. A
    test that wanted to pull a welded rod of layer 1 got a hand with no grip and no word
    why (`hand.state` shows `grip: null`). Proposal: `hand.state` keeps what the last grab
    found (`last_grab: {gripped, nearest: {entity, layer}}`), so "the part is a layer in
    front of the hand" can be read instead of guessed.
126. [open] **Nothing fastens a part to the board by itself** (joint, build): to look at a rod
    welded to a post in the live workshop there was no post. `joint.make {kind: "weld"}` and
    `{kind: "screw"}` want a second body, `build.fix` refuses a part on the bare board, and
    the catalog has no fixed kind. What worked: `build.spawn {kind: "block"}` and then
    `entity.patch {component: "physics.RigidBody", pointer: "/kind", value: "fixed"}`, which
    no hint names. Proposal: `joint.make {kind: "weld" | "screw" | "bolt", a, at}` without
    `b` fastens to a point of the board, as a slide and a spring already do
    (`build.BoardPoint`), or the catalog gets a post.
127. [open] **The mark of a connector is not in the picture taken right after it was made** (build,
    render): a weld's bead and a screw's head are entities `build.follow` places in the next
    tick, so a screenshot between `joint.make` and the first step shows two parts and no
    fastener. The first pictures of the sag looked like a rod floating beside a post.
    Proposal: the makers place the mark themselves (or `render.screenshot` says when marks
    are pending).
128. [open] **A program that steps several ticks before a frame hears less than the game plays**
    (effect, gv-mcp): the effects of the ticks of one frame are merged ("the same sound is
    started once in a frame"), so `gv.step(3)` between two frames turns three creaks into
    one, and a run that steps 60 ticks and then asks `effect.recent` sees the bursts but
    `audio.render_offline` of that session does not sound like the game at 60 frames a
    second. The tests frame after every tick to hear what a player hears. Proposal: a step
    mode that renders (or at least mixes) one frame a tick, `sim.step {ticks, frames:
    "each"}`, and a note in `effect.recent` when bursts of several ticks shared a frame.
129. [open] **There is no reading of energy** (physics): "bending adds no energy" had to be
    measured in Rust (`RigidBody::kinetic_energy` through `PhysicsState`, the heights from
    the transforms). `physics.body` gives mass, inertia and the velocities, from which an
    agent can work it out body by body, in f32 through JSON. Proposal: `physics.body`
    returns `kinetic_energy`, and `physics.stats` the sum over the awake bodies.
130. [open] **A torque that hovers at a threshold flickers, and the rule that reads it has to know**
    (physics, joint): as a sagging beam with a weight on it slows down, the torque its weld
    reads crosses the yield torque back and forth from tick to tick (24 single-tick gaps in
    one sag with the workshop's settings). "It started bending" needed a pause of half a
    second to mean one thing, found only by counting the starts. Nothing in `joint_load`
    says how steady a reading is. Proposal: the load carries the spread over the last few
    solved ticks (or a smoothed value next to the raw one), so rules that compare it with a
    threshold can ask for a steady reading instead of each inventing a hysteresis.
131. [open] **`synth:ratchet` cannot be made low** (gv_audio): its `freq` ("click ping frequency")
    hardly moves what is heard. Each click is `click(freq, decay, 0.5, ..)`, half of it white
    noise, and the noise sets the spectrum: measured with `measure_candidates`, one click at
    `freq` 100, 300 Hz and three at 20 a second with `freq` 120 Hz all have their centroid at
    4 740 to 4 940 Hz. "A slow, low ratchet" for a creaking weld could not be built from it;
    the creaks are `thud`s. Proposal: a `noise` parameter on `ratchet` (as `thud` has), so a
    pawl can be a dull tick as well as a bright click.
132. [open] **A capture takes every id-shaped string for a reference, `vars` too** (gv_assets,
    script): `capture_entities` cannot tell an entity field from a string that looks like
    one, so a script's `vars` holding `"12v0"` came out remapped (a listed entity) or null
    (one outside the list). ADR 0009 says a copy keeps its `vars` as they are; `body.copy`
    had to leave `script.Script` out of the capture and write it onto the copy afterwards
    (`set_json`), and `machine.copy` met the same: both share `body::capture_for_copy`, which
    leaves the scripts out and writes them afterwards (`Capture::put_scripts`); `machine.save`
    escapes `@` strings itself. Proposal: `CaptureOptions.verbatim:
    [component names]` (copied as they are, `@` strings escaped), or entity references in
    `vars` that say they are references.
133. [partly fixed `9889d77`; open] **"A world at rest writes nothing" cannot be checked on `core.Transform2D`** (physics):
    `physics.writeback` borrows the column mutably every tick, whatever moved, so its write
    version is new every tick in a world where every body sleeps. The tests of stages 4 and 5
    compare with a world of plain parts instead of asserting no write
    (`copies_at_rest_write_what_parts_write`), which hides the column's true cost. Proposal:
    the write-back takes the column only when a body is awake (or touches only the rows it
    changes), so the version means "a pose changed". Met again in stage 5, part C
    (`what_whole_machine_edits_cost`): the column's version moves every frame in an empty
    world, so the test compares every pose instead. Stage 5's review found `physics.Velocity`
    and `script.Script` written every tick at rest too; both are now written only where a
    value changed (`a_world_at_rest_writes_no_column_but_the_poses`), which leaves
    `core.Transform2D` the one column a world at rest writes.
134. [open] **A tied rope's segments are no bodies, a loose rope's are** (build, connect): the
    segments of `build.rope` have no collider, those of `build.spawn {kind: "rope"}` are
    parts with one. A method that refuses ropes has to answer both "is not a body" and "is a
    segment of a rope" for what a player sees as the same thing. Proposal: one word for both
    in `body.info` (`rope: cable`), or colliders on every segment.
135. [open] **`joint.connected` has no default `rule`** (joint): `{entity}` alone is refused with
    "missing field `rule`"; every first call needs a second. Proposal: `fastened` by
    default, as the editor's selection uses.
136. [open] **A store's version says "written", not "what changed"** (core): any mutable borrow of a
    column bumps it, so `physics.Joint`'s version moves in every tick a weld bends (bend.rs
    writes the joint's anchors), a hand grips or a motor parks, though nothing was joined or
    parted. `machine::track` first keyed its pass on it and ran a whole-world pass in every
    tick a weld sagged (`a_bending_weld_runs_no_pass` failed with 58 passes in 60 ticks); it
    now keeps the fasteners' bodies and compares them when the joints were written. Proposal:
    a second counter per column for inserts and removes only (`structure_version`), so a cache
    of who-has-what does not have to look at the values.
137. [open] **The log is the process's, so tests that count warnings race** (core, tests): `log.tail`
    reads one ring for every app of the process, and `cargo test` runs tests in parallel:
    `hostile_data_is_repaired_by_the_next_tick_with_one_warning` saw the warnings of the
    2 049-body test and of the random assemblies until the three took turns on a mutex.
    Proposal: records carry the app they came from (an id `log.tail` filters on by default),
    or a per-app capture for tests.
138. [partly fixed `9889d77`; open] **A machine saved in the browser reaches no catalog** (catalog, assets): `machine.save`
    writes into a folder package natively; a draft bundle takes the file, but the catalog
    reads kinds from mounted packages only, so the browser's `build.spawn {kind}` does not see
    it (`dry_run` returns the file to keep). Proposal: the catalog reads `prefabs/kinds/` of
    draft bundles too, marked as drafts. Until then (stage 5's review) a save into a bundle is
    refused with that hint instead of answering `written: true` for a kind nothing can spawn,
    and `package` takes a package id only (a path wrote wherever it pointed).
139. [fixed `2a09088`; a proposal open] **An untagged enum in a component breaks binary snapshots, silently until a restore**
    (core, persistence): `sense.Watch.source` is `{component, pointer} | {joint}` as
    `#[serde(untagged)]`; JSON took it, but `app.restore` of a postcard image failed with
    "Serde Deserialization Error" in the column, row 0, and no hint (postcard cannot tell
    untagged forms apart: it asks for `deserialize_any`). Registering the component and
    saving worked; only the first restore said so. Fixed in sense.rs by tagging the forms
    when the format is not human readable. Proposal: `World::register` round-trips a
    component's default or example through postcard (or a test walks every registered
    component through both formats), and the snapshot error names the likely cause.
140. [open] **`snapshot.export` answers two shapes** (core): `{format: "postcard"}` puts the image in
    `data`, `{format: "json"}` is the image itself, so `reply.data` is null for JSON and
    `snapshot.import {format: "json", data: null}` is refused; JSON also leaves the physics
    world out unless `full: true`, and an import of it hashes differently. Proposal: the same
    envelope for both (`{format, data}`), and the hint of a JSON import without opaque
    resources says that the hash will differ.
141. [fixed `2a09088`; a proposal open] **A wall-clock watchdog in a test flakes when the machine is busy** (script, effect
    tests): `effect_state.rs`'s `a_flood_of_bursts_is_bounded_and_counted` has a script emit
    100 000 bursts in one `on_tick`. Alone it takes 1.0 s (test profile, native); the hook
    watchdog (`ScriptPlugin.hook_timeout_s`) is 2 s, and the engine always builds the plugin
    with the default. With the file's other tests on parallel threads and a load average of
    about 25 from other processes it ran past 2 s in three runs of four during stage 6 ("ran
    longer than the 2 s watchdog", the sim paused, `last_panic` set): nothing in the
    simulation changed, only the clock (it also stopped `cargo xtask check`). **Fixed** in
    stage 6: `gv_script::set_hook_timeout(app, secs)` sets the hook watchdog while the engine
    runs (`tests/sandbox.rs`), and the flood test sets 60 s. Still open: an `EngineConfig`
    field for the script watchdogs, for engines that run heavy scripts on purpose.
142. [fixed `2a09088`; a proposal open] **`bending_costs_a_small_part_of_the_tick` has a bound 1.24 times what it measures**
    (joint tests): `joint_bend.rs` asserts `joint.stress` < 3.0 ms with 500 welds bending; it
    measures 2.42 ms alone on a quiet machine (stage 5 and stage 6 alike; held 0.12 ms, tick
    9.0 ms), but 3.87 and 4.34 ms native and 3.34 ms wasm inside `cargo xtask check` while the
    machine ran at a load average of 24 to 120 (10 cores; other processes and the check's own test
    threads), so two checks in stage 6 failed on it (twice native, once wasm) with no change to
    `joint.stress`.
    The test's own comment says its bounds are "several times what was measured, so that a
    loaded machine passes". The share of the tick (27 %, bound 30 %) does not move with the
    load. **Changed** in stage 6: the absolute bound is 12 ms (about five times the
    measurements, as the comment says), the share and the other bounds as they were; the
    test's comment and joint.md say why. A regression of 25 % (the 2.99 ms of stage 5's first
    bends in series) no longer fails the absolute bound: a load-free measure of it (a count of
    the work, or a ratio to a reference load measured alongside) is still to be found.
143. [open] **Turning a wheel by hand needs `hand.turn` as well as the cursor** (hand, stage 6 C):
    the solid hand's wrist holds the angle of its grip (0.08 N·m, slips past 2.5 rad), so a
    hand that grips a wheel's rim and only moves round the hub drags the wheel against its own
    wrist and the wheel barely turns. The generator flow of `tests/devices.rs` moves the cursor
    round the rim and turns the grip one 15° step every three ticks with it. The physics
    angular velocity it gives (2.8 rad/s) is less than the turn it shows, as the hand moves
    partly by position correction. Proposal: a `hand.crank {center}` (or a wrist that follows
    the grip's angle when the hand circles a pin) for the obvious "turn this wheel" intent.
144. [open] **`editor.move` of a wire moves its first plug, not its middle** (editor, stage 6 C): a
    rootless machine kind's pivot is its first body, so a wire placed with `editor.move {to}`
    puts `plug_a` there and `plug_b` 80 mm right of it, and the cable drags whatever plug is
    not carried. The tests lay their wires out with that in mind. Proposal: a `meta.kind.pivot`
    in kind files (the wire's middle), used by `editor.move` and `build.spawn`.
145. [fixed `970dbd8`] **`build.motor` named a kind file's motor pin "motor"** (build, stage 6 C): `set_drive`
    renamed a pin to "motor" or "anchor" by its drive, so the electric motor's `pin` lost its
    name (a test that found it by role failed: "no entity named pin"). **Fixed**: only the
    names it gives itself ("motor", "anchor") follow the drive; a regression test holds it.
146. [fixed `970dbd8`] **A held motor did not turn as a generator** (power, stage 6 C): part B braked a
    `hold` motor whenever it was not powered, so the electric motor (idle `hold`, as a kit
    motor should hold its load unplugged) wired to a lamp alone could not be turned by hand.
    **Fixed**: a held motor brakes when nothing else conducts on its net or when its net has
    a battery too weak to power it; on a net with a lamp and no battery it is a generator
    (power.md, "Idle").
147. [open] **One socket a battery means one device a battery** (power, stage 6 C): nets are single
    wires and a socket holds one plug, so a battery, a motor and a lamp cannot share a net
    without a device with two sockets (only the button has them). The "battery runs down"
    flow moves the wire from the lamp to the motor. Proposal: a splitter kind (one plug in,
    two sockets out, one node) or a second terminal on the battery: data only.
148. [open] **A wire's cable does not sag** (connect, stage 6 C): a rope is a distance limit drawn
    as a straight line between its ties, so a slack 150 mm cable between plugs 100 mm apart is
    drawn as a straight 100 mm line. It reads as a wire, but not as a hanging one. Proposal: a
    drawn sag (a catenary of the rope's length between the ties, a few stretches) for ropes
    of the `power.Wire` kind or for any slack rope.
149. [open] **`physics.set_gravity` does not hold in the workshop scene** (build, stage 7 A): to take
    pictures of the test tools floating in the air, gravity was set to 0, and the next tick's
    `build.prepare` put the workshop scale's gravity back (connect.rs `apply_scale`; documented
    in workshop.md's Systems table, but the call itself said nothing): the plates fell onto the
    bench. Proposal: `physics.set_gravity` answers with a `note` when `build.Workshop.scale`
    will set gravity again (the scale in the data), with the hint to set the scale to null
    first.
150. [open] **Checks against old builds were pinned on the game's start scene** (tests, stage 7 B):
    putting a tool shelf and its kit into the workshop scene changed every digest of it, and
    with them the proofs that an earlier stage changed nothing but one thing
    (`oracle::hash_before_stage_4` on the start scene, body_state's and effect_state's motion
    digests from before stages 1 and 2): those runs cannot be made again over another scene,
    so they were dropped or restated (the values are in the files' history). Proposal: a
    check against an old build runs on a scene of its own, frozen under `tests/data/`, not on
    the scene the game starts with.
151. [open] **No way to put a tool's tip somewhere** (tool, stage 7 B): a player (and a test) turns
    the torch down with `hand.turn {steps: -6}` and moves the hand until the tip is where the
    work is, reading `tool.info.tip` and correcting the cursor by what is still missing
    (hand_tools.rs `tip_to`, up to a few hundred ticks). Proposal: `hand.move {player, tip:
    [x, y]}` that moves the hand so the held tool's tip goes there (the grip and the tool's
    pose are known).
152. [open] **No `tool.unload`** (tool, stage 7 B): a test that needs a tool emptied patches
    `/loaded` of `tool.Tool` to `{}` with `entity.patch`; the consumables vanish without a
    trace. Proposal: `tool.unload {tool, kind?, count?}` that spawns them at the tip (through
    `build.spawn`, refused where there is no room), the inverse of `tool.load`.
153. [fixed `00e6ae0`] **A part a hand made could be out of its reach** (hand, stage 7 B; fixed): `hand.spawn`
    of a screw at a solid hand answered "spawn: screw 58v0", and the grab next answered "grab:
    nothing within reach": the hand put a box-shaped kind as far off as its corners reach
    (4.3 mm for an 8 x 3 mm screw), its top 4.8 mm from the hand, beyond the 4 mm a grab
    reaches (a torch's 22.5 mm). `Kind::reach` now takes a box's own extent, and
    `a_hand_makes_every_part_within_its_grab_reach` (hand_tools.rs) makes and grabs every kind.
154. [open] **Bounds written for the old items did not hold for the consumables** (workshop, stage
    7 B): the stability tests used the 2 g screw item; its successor weighs 0.44 g and a hand's
    5 N pushes it 1.8 mm into the bench (a nut 3.2 mm, a weld rod 3.4). The tests hold the old
    bounds with the lightest tool item left (a 4 g anchor) and the consumables with bounds of
    their own; the limit is in workshop.md. Proposal: a hand that presses with at most a few
    times the weight of the lightest thing it touches, or consumables of 2 g and more.
155. [fixed `962106f`] **"Tool" meant two things** (editor, stage 7 B; fixed): the editor's Select / Axle /
    Motor / Fix / Rope were its *tools* (`editor.tool`) while a tool became a body a hand works
    (`tool.Tool`). They are edit modes now, `editor.mode`, a clean rename with no alias: an old
    `editor.tool` call answers METHOD_NOT_FOUND with `editor.mode` in `data.similar`, and
    `editor.state` says `edit_mode` (its `mode` is still stasis or hand).
156. [fixed `723ae9f`] **`build.catalog`'s `tool` still meant "tool item"** (catalog, stage 7 B; fixed in stage
    7's review): it marked the anchor and motor items (what `build.use` applies), not the torch
    and the screwdriver (those have `kit`), and the editor's selection said `what: "tool"` of
    an anchor and `"part"` of the torch. The flag is `item` now (the registry fixture and the
    panels follow), and the selection says `item` of an item and `tool` of a body with
    `tool.Tool` (`tool_means_one_thing_in_the_api`, tool_agent.rs).
157. [open] **A test run reads the packages of the working tree** (tests, stage 7 B): panels, scenes
    and tables are read at run time, so a long background run of one commit's tests, while the
    next commit was being written, pressed the next commit's toolbar and compared its pictures
    (two golden images failed for nothing). Proposal: `cargo xtask check
    --commit <rev>` that tests a commit from a clean export of it (one target directory), or a
    note in tooling.md to keep `packages/` still while tests run.
158. [fixed `723ae9f`] **`tool.use` did not work in the game's gravity** (tool, stage 7's review; fixed): tool.md's
    quick start (`build.spawn` a torch, `tool.load`, `tool.use`) welded nothing in the workshop:
    nothing held a tool no hand held, so it fell off the seam in the first ticks, and every
    `tool.use` test ran without gravity, which hid it. `tool.use` now holds such a tool still
    where it is until the work ends (`tool.Steady`), and `tool_use_as_the_quick_start_says_welds_in_the_workshop`
    (tool_agent.rs) runs the quick start in the start scene. Lesson: a test fixture without
    gravity hides what the player's world does; one test per method in the game's world.
159. [fixed `c679909`] **The panels wrote characters the UI font does not have** (editor, stage 8; fixed): the
    inspector wrote an electric motor's resistance as "66.5 ?" since the power stage (14274bf):
    its `Ω` is not in ImGui's default font, which draws a missing character as `?`, and no
    test read the panels' characters (`ui.tree` gives the text as written, so every check of
    the text passed). `ImguiBackend::draws(c)` says what the font draws, and
    `the_panels_write_only_what_the_ui_font_draws` (readouts.rs) checks every shipped panel;
    the inspector says "ohm". Lesson: a text check through `ui.tree` proves what is written,
    not what is drawn; a picture or the font has to be asked.
160. [fixed `c679909`] **A selected connector that broke took its own explanation with it** (editor, stage 8;
    fixed): the inspector shows the selection, and a weld that breaks is gone, so the
    selection was cleared in the same frame and the note of why it broke had nowhere to be
    shown (`a_weld_gauge_rises_as_a_load_is_hung_on_it_and_the_note_says_why_it_broke` failed
    with `broke: null`). The selection now moves to the part the connector held, which shows
    the note; an agent reads it as `editor.state`'s `broke` (or the `joint_broke` signal).
161. [fixed `c679909`] **Every wasm test that booted an engine left an empty `.gravivarg/` in the source tree**
    (persist, stage 8; fixed): under node the default storage probes that its folder is on the
    host disk, and the probe created `.gravivarg/` in the working directory (the crate's
    folder under `cargo wtest`) and left it there, empty: `apps/gravivarg/.gravivarg` and
    `crates/gv_engine/.gravivarg` came back after every wasm run, and looked like a native test
    writing outside its temp folder. The probe now removes the folders it made
    (`default_storage_under_node_makes_no_folder_until_it_writes`). Lesson: a probe is a
    write; undo what it made.
162. [fixed `c679909`] **The game's panels asked for the same `editor.state {}` six times a frame** (ui, stage 8;
    fixed): each panel's data source is its own call, so the status line, the toolbar, the
    menu, Parts, Motors and the hand's note each built the editor's whole state every frame.
    Sources due in the same frame with the same method and params now share one call
    (`panels_reading_the_same_source_share_one_call_a_frame`).
163. [fixed `c679909`] **A layout test that checks only the windows misses a row cut at the edge** (editor, stage
    8; fixed): the inspector stayed inside the viewport and apart from the other windows, and
    still a fixed row's Remove button was half outside it once the row said what it holds to
    ("Welded to block 57v0"): ImGui clips a window's content at its edge, so nothing failed.
    `the_inspector_at_its_busiest_keeps_clear_of_the_other_panels` now asks every view's rect
    (`ui.tree` gives them) to stay inside the window, and the row's label sits in a box of its
    own (`button` `align`, `width: -n`) so the gauge and the button keep their place. Lesson:
    ask `ui.tree` for the rects of what is in a window too, and look at a picture.

## The five use cases through gv-mcp (stage 8 B, December 2026)

One agent session, cold, through the gv-mcp tools (`rpc.discover`, `help()`, the system docs),
building ADR 0009's five use cases in the workshop on a headless engine; then the same steps
fixed as `tools/agent/workshop_e2e.py` (nogpu, node, headless: the same hashes) and written up
in agent.md, "Building the five use cases". What it cost: about 70 tool calls (most of them
`run`s) for what the fixed session does in 6; most of the extra ones were the guesses below.

164. [fixed `2176fec`] **`build.spawn` said which entities it made but not which was which** (build, stage 8 B;
    fixed): an electric motor came back as `entities: [57v0, 58v0, 59v0]`, and the agent read
    each with `entity.get` to find the pin and the socket; once it took the crank for the
    battery (counting ids) and patched the wrong entity. A machine kind's reply has `names`
    (role → entity, the first of each name), declared in results.rs
    (`the_five_devices_are_kinds_of_the_catalog`).
165. [fixed `2176fec`] **`build.workshop` said gravity 9.81 at tick 0 with scale 10** (workshop, stage 8 B;
    fixed): the scene's scale is applied by the first tick, and the read gave the physics
    world's value until then, so the agent's first look at the workshop showed the wrong
    gravity. It now gives 9.81 / scale whenever a scale is set
    (`the_scale_makes_parts_fall_as_slowly_as_parts_that_big`).
166. [fixed `2176fec`; a proposal open] **`power.wire` put a plug inside another body, and nothing said why it never docked**
    (power, stage 8 B; fixed): a battery under the motor it was to drive had its terminal's seat
    4 mm inside the motor's housing; the wire was made, the plug was pushed out in the first
    tick, and `dock.info` said only "plug 75v0 came out of 60v0 and docks again once it has
    been farther than its reach". It took `physics.overlaps` to see it. `power.wire` now refuses
    a seat another body covers, with `blocked_by` and `socket`
    (`power_wire_refuses_a_seat_another_body_covers_and_says_which`). Still open: `dock.info`
    could say what pushed a plug out (the body it overlapped when it left).
167. [fixed `2176fec`; a proposal open] **A part spawned over a pin does not go on it** (build, stage 8 B; doc): the crank spawned
    on the motor pin's layer at the pin stayed loose; `build.axle {at: pin, part}` puts it on
    the pin (`made: "motor"`); a part locks onto a pin only when it arrives on the pin's
    layer from another (a hop, a layer move). agent.md's worked example now shows it. Proposal: `build.spawn` notes a free pin under the new part's socket.
168. [open] **Welds are soft under a stalled motor's torque** (joint/physics, stage 8 B; open): the
    motor first stood on two blocks welded with `build.fix` (no `strength`), and with a hand
    holding the crank (0.14 N·m) the block-on-block weld gave 32°, springing back when let go:
    the workshop solves with one iteration (`num_solver_iterations: 1`). Two axles through the
    housing into the board held it within 1.6°. Proposal: more solver iterations, or a stiffer
    joint for fixed sets; either changes every golden of the workshop, so not here.
169. [open] **A part resting exactly on the bench is refused** (build, stage 8 B; open): `rod_7` at
    y 5.5 mm (its half-width) touches the bench and is "no room", `blocked_by: [bench]`; the
    hint is right, and 0.5 mm higher works. A box kind may rest on what it touches
    (`SPAWN_TOUCH`); a rod's room is circles with no such allowance. Proposal: the same touch
    allowance for every room shape.
170. [fixed `2176fec`] **`gv.step_until` right after `hand.work {on: true}` is met at once** (hand, stage 8 B;
    doc): a hand's input takes effect at the next tick, so `tool.info.working` is still false
    when the condition is first checked, and no weld was made. Step one tick first (agent.md
    "Building the five use cases", `press`; tool.md's agent line says it now).
171. [fixed `2176fec`] **A solid hand moved through parts throws them** (hand, stage 8 B; doc): moving the
    still-solid hand up under rod B flung it into the ceiling and broke the weld. Make it a
    ghost first (`hand.materialize {on: false}`). Agent.md says so; the spring is physical.
172. [closed `2176fec`: no change needed] **A hand pushing at a fixed x slid off a sagging rod** (stage 8 B; the agent's error): at
    136 mm from the weld the end bent away under the hand at 0.4 rad and the torque fell to the
    rod's own weight: no snap. At 60 mm it sagged at its yield torque and snapped at 0.5 rad.
173. [open] **`joint.info` takes `joint`, the other reads take `entity`** (joint, stage 8 B; guessed
    wrong once): the error named the field and its schema, one retry. Proposal: `joint.info`
    and `joint.set` take `entity` as another name for `joint`, as the other reads do.
174. [partly fixed in stage 8's review fixes; open] **`machine.save` writes into the source tree by
    default** (machine, stage 8 B): the default package is the boot scene's (`core`), so an
    agent exploring the repo wrote `packages/core/prefabs/kinds/agent_crank_stand.prefab.json`
    (removed by hand); stage 8's review saved a machine named `battery` over the core device.
    Fixed: a name the catalog has as a machine kind is refused unless `replace: true` (the
    reply's `replaced` names the file), so a save never replaces a device. The fixed session
    runs each engine with `--packages=<a temp copy>` outside its working directory, under node
    too (179). Open, the proposal: refuse the default when the package is the repo's `core` and
    no `package` was given, with a hint naming `package`, `dry_run` and `--packages`.
175. [open] **The catalog says less than it could about machine kinds** (catalog, stage 8 B; open):
    `build.catalog`'s `sockets` lists pin sockets only, so a battery and a motor show `[]` (no
    power socket), and a saved machine's `machine.bodies` counts its plugs (12) where
    `machine.save` said 8 bodies. Proposal: list dock sockets with their tag, and count plugs
    apart.
176. [open] **A saved machine of two devices has two `housing`s** (machine, stage 8 B; open): the
    motor's and the button's housing keep their role name, so `names` (164) gives the first;
    `machine.members {name}` lists both. Proposal: `machine.save` prefixes roles that clash
    with the device's kind (`electric_motor.housing`), as it numbers parts.
177. [open] **A torch left by `tool.use` falls onto the work once the weld is made** (tool, stage 8
    B; open): `tool.Steady` holds it only while it works; the session deleted it. Proposal:
    `tool.use {keep: true}` holds it until `tool.use {tool, release: true}`.
178. [open] **A marble "rolled onto" the button meets its housing, not its cap** (stage 8 B; open):
    the cap (14 mm) sits on a 12 mm housing, so a marble rolled along the bench hits the side.
    The session dropped it on the cap. Proposal: a ramp kind, or a flush button kind, for a
    rolled marble.
179. [fixed in stage 8's review fixes] **`--packages=<a folder>` outside the working directory did
    not boot under node** (engine, stage 8 review): the wasm build mounts only its working
    directory, so agent.md's advice (a copy of the packages anywhere) failed on the node engine.
    The engine mounts each package root it is given (`gv_platform::web::mount_host_dir`);
    `tools/agent/workshop_e2e.py` runs every engine on a copy outside its working directory.
    Left as it was: a root emscripten's file system has as a folder already (`/tmp`, or a folder
    above the working directory) counts as mounted and is not (the working directory's mount
    has the same check); checking that the folder is on a NODEFS mount would close it.
180. [fixed in stage 8's review fixes] **The torch's tip on a weld rod loads nothing, and nothing
    said where it loads** (tool, stage 8 review): it takes a rod at its jaw, 30 mm behind the
    tip; `tool.info` gave the tip only. `tool.info`'s `load_at` gives each loaded kind's point in
    the world, and agent.md says it.
181. [fixed in stage 8's review fixes] **`build.motor` refused an electric motor's housing**
    (power, stage 8 review): `build.spawn`'s `entity` is the housing, and the hint sent the agent
    to `build.axle {motor: true}`, a second, self-powered motor. The housing stands for its one
    motor pin; a body with several is refused with them in `data.pins`.
182. [fixed in stage 8's review fixes] **agent.md's worked example did not run as written**
    (docs, stage 8 review): its block called `spin`, which only the prose described, and two
    calls missed required fields. The helpers are a block of their own, and
    `tests/tool_agent.rs` runs the blocks and checks every inline call's fields.
183. [open] **Steel rods on the upper board barely show in pictures** (render, stage 8 review;
    older than stage 8): a perforated steel rod anywhere in the upper two thirds of the board, on
    any layer, draws at nearly the board's tone under the key light's bright band; its holes,
    pins and shadow show, its body hardly (an agent judging UC3 by picture cannot see the rods
    it welded). A tint on the rods (`render.Visual.tint` [0.55, 0.6, 0.68]) makes layers 1 to 3
    read and leaves layer 0 pale in the bright band. Proposal: give the board and the steel parts
    contrasting finishes (a painted or darker board, or a zinc or blued finish on the parts'
    cooked material) and soften the key light's band on the upper board, held by a headless
    picture test of the rod-to-board contrast at several heights and layers; it changes the
    workshop's look and its world goldens (tests/golden/weld_bent_workshop.png,
    effects_seen_workshop.png), so it is a design change of its own.
184. [settled: within its bound on a quiet machine] **`perf_effect_systems_share_of_the_tick` was over its bound** (effect, found running
    the perf tests for stage 8's review fixes): on the rover scene the five effect systems take a
    median 1.76 to 1.86 % of the tick in four runs (the bound is 1.5 %), the rope scene 0.48 to
    0.50 % (effect.md "Cost": 1.24 % and 0.23 % medians). Against effect.md's table the
    systems take 44 % (rover) and 146 % (ropes) longer while the tick takes 12 to 14 % longer;
    `effect.destroyed`, the one that does next to nothing, takes what it did, so it is not the
    cost of running a system. The effect code has not changed in a tick since then (970dbd8 only
    added a frame's glow), and nothing in the fixes runs in those scenes' ticks but
    `editor.breaks`, which adds to the tick. Measured with another program using about two cores
    throughout; whether the machine or stages 5 to 8 moved it takes a run of an older commit on
    a quiet machine. Then: find what slowed `effect.motion` with no body awake (1.2 to 3 µs),
    or measure again and say why the bound moves.
    Settled: on the same commit (c478944) with the machine quiet, all eleven perf tests pass
    (`cargo test -p gravivarg --test perf -- --ignored --test-threads=1`, 84 s), this one
    included: the busy machine moved it.

## A QWOP ragdoll through gv-mcp (December 2026)

An agent built a side-view ragdoll robot (ten parts on layers 2 to 6: feet, calves, thighs,
torso, gear head, arms on free axles; motors at hips and knees) in two `run`s, drove it with
keys through a machine script, tuned it (rod_7 feet, 1.5 rad/s, 0.02 N·m: alternating A/D
shuffles it forward), saved it with `machine.save` and as a project (`tools/agent/ragdoll/`). Every joint went in on
the first try; `machine.save` kept names, tints, motor torques and the script with its vars. What got
in the way:

185. [fixed 24ccddd: `machine.write_script {entity, code}`] **An agent with only gv-mcp could not give a machine a script of its own**:
    `machine.script {src}` takes a script file in a package, and no method writes one
    (`assets.*` read only). The controller (`motor_keys.lua`) had to be written with file tools.
    Proposal: `machine.script {code}` stores the source in the boot package beside what
    `machine.save` writes (`<package>/scripts/<machine>_<name>.lua`, refused in a browser
    bundle as saves are), or an `assets.write {path, text}` for folder packages.
186. [open] **A hinge's `a` and `b` swap between making and reading it**: `joint.make {kind:
    "hinge", a}` takes `a` as the part that turns; `joint.info` and `joint.list` give `a` as what
    it turns on and `b` as the part. A script finding a motor's direction has to know this.
    Proposal: hinge replies name them `part` and `host` (as `build.axle`'s reply does), keeping
    `a`/`b` for the vocabulary's other kinds.
187. [open] **`editor.spawn` (the Parts window) drops a tall machine kind out of the world**: the
    kind's first body goes to the view's centre, so a robot whose first body is its foot puts its
    head into the ceiling; the spot search then walks outward and accepts x 0.374, past the
    bench, where it falls (y -3.8 m after two seconds). `build.spawn`'s refusal also names the
    first body's box ("needs its 70.0 x 10.0 mm box clear") for a machine 0.19 m tall.
    Proposal: put a machine kind's box centre at the view's centre (resting it on what is below,
    as a part dropped there would), refuse spots where any of its bodies is outside the room,
    and name the machine's box in the refusal. A test: spawn a tall machine kind through
    `editor.spawn` in the workshop and assert all its bodies are above the bench and inside the
    walls.
188. [open] **The Motors panel names motors by kind and id** ("rod_5 63v0" four times): a
    ragdoll's hips and knees cannot be told apart. Proposal: show the part's `core.Name` when it
    is not its kind ("thigh_r"), and the machine's name.
189. [open] **A script's vars travel with `machine.save` and `machine.copy`, cached ids
    included**, and a kind spawned in a fresh world can get the same entity ids as the original
    (the ragdoll's root was 82v0 in both): a script that caches pins by root silently drives
    the wrong entities unless it clears its cache in `on_spawn`. Proposal: machine.md
    "Scripts" says so (ids in vars are stale after a save, a copy or a spawn; resolve by role
    in `on_spawn`), or the save drops vars a script marks as runtime.
190. [open] **No way to ask which keys are free for a machine's script**: the hand uses e q x z f
    t r, Delete, Backspace and Space (`hand::RESERVED_KEYS`), the kinds' spawn keys take 0-8 b m n
    o s u w (`build.catalog`'s `key`), the editor more in stasis; QWOP's own keys are all taken.
    Proposal: `hand.state` (or a `input.bindings`) lists the keys in use while running and in
    stasis.
191. [open, docs] **editor.md says projects live in `.gravivarg/saves/` natively**: that is debug
    builds; a release build keeps them in `~/Library/Application Support/gravivarg/saves`
    (gv_persist `storage.rs`), so a project saved by a debug engine is not seen by a release one.

