# Machine: what a machine is, who belongs to it, its scripts (apps/gravivarg)

## Purpose

A **machine** is a set of bodies bound together: three rods welded together are one, and
nobody has to group them. It is the unit a player and an agent name, script, move, copy,
delete and save as a whole. Designed in [ADR 0009](../adr/0009-core-entities.md) §5: what a
machine is, its root, membership that follows connectivity, scripts that hear every member
(through gv_script's relay), the methods that read and name machines, a machine as a whole
(`machine.move`, `shift`, `copy`, `delete`, `save`, on gv_assets' `capture_entities`), machine
kinds in the catalog, the editor's machine selection and the hop that takes a machine.

- `apps/gravivarg/src/machine.rs`: the `machine` plugin: the components, the member index,
  the relay, the root's follow (Tick 540).
- `apps/gravivarg/src/machine/track.rs`: `machine::track` (Tick 532, and from `build::tidy`),
  the graph of the bound rule (`machine::Graph`).
- `apps/gravivarg/src/machine/api.rs`: the API group `machine` (13 methods); the reads and
  the naming ones.
- `apps/gravivarg/src/machine/whole.rs`: a machine as a whole (`machine::whole::Whole`): move,
  shift, copy, delete, save; the editor calls the same functions.
- `apps/gravivarg/src/catalog.rs` (`load_machine`), `build.rs` (`spawn_machine`): machine kinds.
- `apps/gravivarg/src/results.rs`: what the methods answer (`Machine*`).
- `packages/core/scripts/machine_impacts.lua`, `machine_toggle.lua`, `machine_spare.lua`: three
  example scripts.

Everything a machine is lives in two components, so it is in every snapshot, the same natively
and in wasm, with frames or without, and after a restore at any tick. What is kept between
passes (the member index, the tracker's versions) is runtime, rebuilt from the components.

## What a machine is

A machine is a **`bound` set** ([joint.md](joint.md#one-connectivity-rule-buildconnected_setworld-root-rule)):
the bodies joined by welds, screws, bolts, links, slides, springs and hinges (pins both ways,
host and part), not by docks or ropes, and **not through the ground**: a body that cannot
move (the bench, a board point, a fixed body) is no member and binds nothing to anything. Two
machines welded to the bench are two machines.

It needs no component to be one: `machine.info`, `machine.members`, `machine.bounds` and
`machine.list` answer for any bound set. It gets a **root** when it has to hold something: a
name, a kind, a pivot, scripts, the signals it listens for.

| Component | On | Fields |
|---|---|---|
| `machine.Machine` | the root: an entity of its own, no body | `kind?`, `name?` (plain text, 64 bytes at most), `pivot {body, local}` (a body of the machine and a point on it, finite, within 20 m of its origin), `listen` (`"impact"`, `"contact"`, each once) |
| `machine.Member` | each body of a rooted machine, and each of its script entities | `machine` (the root), `turned_on` (what the machine turned on in this body's collider, written by the track) |

- **The root's `core.Transform2D`** is the pivot's world point and the pivot body's angle.
  `machine.follow` (Tick 540) puts it there; it compares first and writes only what differs,
  so a machine at rest writes nothing. A root has no shape, no look and no physics.
- **Connectors belong to a machine** without a component: a pin to the machine of its host,
  else of its part; a fastener to the lower root of its two bodies (`machine::machine_of`).
  A socket (`dock.Socket`, an entity of its own) belongs to the machine of its host; a dock
  binds nothing, so a plug docked into a machine is not of it ([dock.md](dock.md#machines)).
- **Every `machine.*` method takes any entity of a machine**: a body, a connector (a pin, a
  weld...), the root, or a script entity.

## Membership follows connectivity: `machine::track`

One pass makes `machine.Member` agree with what is bound. It runs at Tick 532 (after
`joint.stress`, 530, broke what was overloaded) and from `build::tidy` when tidy runs inside a
tick (`build.prepare` at 180 sees what was made between ticks; `joint.stress` tidies after what
it broke), and **does nothing unless a store it reads was written since its last pass**: the
versions of `machine.Machine`, `machine.Member`, `build.Fastener`, `build.Anchor`,
`build.Cable`, `physics.RigidBody` and `physics.Collider`, and the two bodies of every fastener.
The joint store itself is not in that key: a bend (which writes its joint every tick it bends),
a hand's grip and a motor change joints without changing what is bound, and run no pass
(`a_bending_weld_runs_no_pass`). A pass:

1. takes `machine.Machine` off a body or a connector (a root is an entity of its own), and
   `machine.Member` off a root;
2. repairs members that are no machine's (a dead root, no root, itself): a body is let go, a
   script entity despawned; a member that cannot move any more leaves (`why: "fixed"`);
3. checks each root's pivot, the lowest root first: a loose pivot body is claimed (it joins);
   one that is gone, cannot move, or is another machine's member moves to the root's **lowest
   body**, keeping its world point (the root's position, in that body's frame; `[0, 0]` if
   that is not finite or farther than 20 m); a root with no bodies left goes, **with its
   script entities**;
4. lets the members that are not bound to their pivot body any more leave (`why:
   "unbound"`): when a weld breaks, the half without the pivot is loose again. A machine of
   more than 2 048 bodies (only data can make one) lets its highest go (`why: "full"`);
5. lets loose bodies bound to a member join: a search from every member at once, a level at a
   time, so **the nearest member decides** (counted in fasteners and pins, through loose
   bodies), and at the same distance **the lower root** takes it;
6. turns on in each member's collider what its machine's `listen` names, and off what the
   machine turned on and no longer names (below).

**Two rooted machines bound together keep their members and scripts** (a battery welded into a
car is still a battery): each member stays where its pivot's search reached it first, and
nobody joins or leaves. `machine.info` says so: `roots` lists every root in the bound set, and
`bound` counts its bodies. Unbound again, nothing changes either.

A pass over what a pass left changes nothing (`a_second_pass_changes_nothing` after every
tracking test), and a pass after a restore runs (the restore writes every store) and finds
nothing to do: the restored run is the uninterrupted one.

### When it happens

| What | Seen | Signals in |
|---|---|---|
| a connector made between ticks (`joint.make`, `build.fix`, the hands) | the next tick's `build.prepare` (180) | that tick |
| a connector broken by stress, or `joint.break` | `joint.stress` (530) of the tick it breaks in | that tick |
| `build.delete`, `body.destroy` | `body.remove` (PostTick 910) despawns; the next tick's 180 tracks | the next tick |
| a component written as data (`entity.set` / `patch`, a scene) | the next tick | the next tick |

The methods of this group that root a machine write the root and its members at once (the
bodies were bound already: no `member_added`).

### Signals

The root hears (and through the relay every script entity of the machine, with `member`):

- **`member_added {member}`**: a body joined (a loose body bound to a member, a pivot body
  claimed).
- **`member_removed {member, why}`**: a body left, alive: `why` is `"unbound"` (no longer bound
  to the pivot body), `"fixed"` (it cannot move any more) or `"full"` (over 2 048).

The log says why too, for an agent without a listening script: one info line per machine and
reason in the pass that let them go (target `machine`, naming up to eight members), e.g.
`machine 23v1: 25v1 left (why "unbound": no longer bound to its pivot body)`; `log.tail
{"target": "machine"}` reads it (`an_agent_reads_in_the_log_why_a_part_left_its_machine`). A
pass in which nobody left says nothing.

A member that is **destroyed** is not removed: its `machine.Member` goes with it, and the
scripts hear the `destroyed` signal it was sent ([body.md](body.md)), with `member`. In the
same tick its machine's pivot moves if it was the pivot body.

### Listening: the signals that cost something

`listen` names the signals a machine's members send only when asked, because each costs
something to make: `"impact"` (`physics.Collider.impact_signal`: a hit harder than the
collider's impact threshold) and `"contact"` (`physics.Collider.signals`: contact and sensor
begin and end; on for the catalog's parts already). The track turns the flag on in every
member's collider that does not have it and records it in the member's `turned_on`; when the
machine stops naming it, or the body leaves, it turns off what it turned on and nothing else (a
collider that sent impacts before it joined goes on sending them). Changing a collider's flags
rebuilds nothing and changes no motion. `machine.script {listen}` adds to the machine's
`listen`; `entity.patch` on `/listen` changes it.

## Scripts

A behaviour of a machine is a **script entity of its root**: `machine.script {entity, src,
vars?, name?, listen?}` spawns an entity with `core.Name` (its role, default `"script"`),
`machine.Member {machine: root}` and `script.Script {src, vars}`. A machine has any number,
each with its own `vars`, `enabled` and error.

**The relay** ([scripting.md](scripting.md#the-relay-extra-receivers-of-a-signal)): the plugin
sets gv_script's hook, so a signal sent to a member, to a connector of the machine, or to its
root is heard by every script entity of that machine too (and the root), in the same cascade
round, with **`member`** (the entity it was sent to) in the data. A signal that names a
`member` of its own keeps it: `member_added {member}` sent to the root reaches the scripts
naming the body that joined. Two machines welded together each hear their own members only; a
weld between them belongs to the lower root (`two_machines_welded_together_keep_their_members_and_scripts`).
Without any root the hook answers nothing at once.

A script **finds its machine** with `gv.get(self.entity, "machine.Member").machine` and **its
parts by role** with `gv.call("machine.members", {entity = root, name = "lamp"})`, never by ids
kept in `vars` (a copy of the machine would not remap them).

Two examples in `packages/core/scripts/`, each with a test:

- **`machine_impacts.lua`** counts the hits any member takes: `vars.impacts`, `vars.hardest`
  (N) and `vars.last`, the role of the part hit (its `core.Name`, else its kind). It needs
  `listen: ["impact"]` (`the_impact_counter_counts_the_hits_of_any_member`).
  ```
  call machine.script {entity: "3v0", src: "core:/scripts/machine_impacts.lua", listen: ["impact"]}
  ```
- **`machine_toggle.lua`** is a switch: each time the member named `from` ("button") hears
  `signal` ("contact_begin"), it flips, tints the members named `lamp` bright or dim, and sends
  `toggled {on}` to the root, so every script of the machine hears it
  (`the_toggle_flips_on_what_its_button_hears_and_shows_it_on_the_lamp`: a signal, then a
  block dropped on the button).
  ```
  call machine.script {entity: "3v0", src: "core:/scripts/machine_toggle.lua",
                       vars: {from: "button", signal: "contact_begin", lamp: "lamp"}}
  ```

### A script of its own, from code

An agent that has only the API (gv-mcp, no file tools) gives a machine a behaviour of its own
with **`machine.write_script {entity, code, name?, vars?, listen?, package?, replace?,
dry_run?}`** (agent-friction 185). `code` is Luau source, 64 KiB at most. In order:

1. **Checked**: compiled and its top-level code run as the file's would be (in the package's
   environment, under the hook budget), keeping nothing (`gv_script::check_entity_code`). Code
   that does not load is refused with `SCRIPT_ERROR` and nothing is written: `data.kind`
   (`syntax`, `runtime`...), `data.message`, **`data.line`**, `data.src`, and a hint "fix line
   N and call machine.write_script again".
2. **Written** into a folder package as **`<package>:/scripts/machines/<machine>_<name>.lua`**:
   `<machine>` is the machine's name (else its kind, else `machine`) in lower-case letters,
   digits and underscores; `name` (default `script`, the same characters, 32 at most) is the
   script entity's role. `package` defaults to the booted scene's package, where `machine.save`
   writes kinds, and is refused as a save is: not a package id, not loaded, a bundle (the
   browser's only place to write) or an archive, a build that cannot write files, no package
   at all; each hint names `package` and `--packages`. The file is read at once, so its first
   tick does not wait for loading.
3. **Attached**: a script entity as `machine.script` makes (`core.Name` its name,
   `machine.Member`, `script.Script {src, vars}`; a machine without a root gets one), compiled
   now (`gv_script::reload_entity_script`).

**Again under its name, the code is replaced**: when the machine has a script of that name
from such a file, the file is written over (in its own package) and that same script entity
runs the new code from its next hook, with its vars (or `vars` given) and without running
`on_spawn` again, as after `script.reload`; no second entity. Every other script running the
file (a copy, a spawned kind: `others` in the reply) runs the new code too. A script of that
name running a package's own file (`core:/scripts/...`) is refused: give another name.
**Another machine's file is not written by chance**: a file that exists and is not this
machine's script of that name (two machines both named `cart`, a kind saved in an earlier
session) is refused with `data.src` and `data.running` (the scripts running it), unless
`replace: true`. `dry_run: true` checks the code and answers what would be written, changing
nothing (the browser too).

The reply: `{root, rooted, script, added, src, package, name, listen, written, replaced, hooks,
others}`. The method is `host` (it writes a file: the control plane and agent programs call
it, script hooks cannot, and inside `script.eval` the script VM is in use, so it is refused
there) and `no_rollback` (refused in an atomic `rpc.batch`). That is why it is a method of
its own: `machine.script {src}` stays a plain state change that scripts call inside ticks
(`machine_state.rs`'s maker script does).

**It travels as a file**: `machine.save` writes the script entity's `src` into the kind, so
`build.spawn` of the kind, in this engine or a later one over the same packages, runs it
(`a_machine_saved_with_its_written_script_spawns_again_with_it`); `machine.copy` shares it.

```
call machine.write_script {entity: "3v0", name: "drive", package: "mygame", vars: {speed: 3},
     code: "function on_tick(self, dt)\n  ...\nend\n"}
  → {src: "mygame:/scripts/machines/cart_drive.lua", script: "41v0", added: true, hooks: ["on_tick"], ...}
```

## API

All take `entity`: any entity of the machine. A body bound since the last tick to a rooted
machine "joins it at the next tick": the methods that would root it refuse with that hint
(`sim.step 1`, or call it on the root). The ground (a body that cannot move), a hand, a set past
2 048 bodies, a script entity whose machine is gone and an entity that is no body, connector or
machine are refused with what to give instead.

| Method | Params | Answer |
|---|---|---|
| `machine.info` | `entity` | `{root, name, kind, pivot {body, local, at}, rot, listen, bodies, scripts, connectors, riders, bound, roots, cut}` (`root` null and only the bound set for a machine without one; `riders`: plugs riding in its sockets, below; `bound`: bodies bound to it, other machines' included; `roots`: every root among them) |
| `machine.list` | `rooted?`, `name?`, `limit?` (1..=2048, default 256) | `{machines: [{root, name, kind, body, bodies, scripts}], count, truncated}`: the rooted ones by root, then the bound sets of two or more bodies that have none (`root` null, `body` its lowest) |
| `machine.members` | `entity`, `name?` (`core.Name`), `with?` (component names, all of them) | `{root, members: [{entity, name, kind, body, script, error}], count}`: bodies and script entities, sorted (`error`: a script's last error, the one `script.Script` keeps, or null); unknown component names are refused with the names meant. The inspector of a machine lists its scripts with it (`with: ["script.Script"]`, editor.md "Read-outs") |
| `machine.bounds` | `entity` | `{root, min, max, bodies, without, layers [lowest, highest]}`: the union of the bodies' tight collider boxes (`without`: bodies whose shape has no box yet) |
| `machine.root` | `entity`, `name?`, `kind?`, `pivot?` (a body of it; default its lowest), `local?` \| `at?`, `listen?` | `{root, name, kind, pivot, bodies}`; refused when it has a root already |
| `machine.pivot` | `entity`, `body?` (default the entity when it is a body of it, else the pivot's body), `local?` \| `at?` | `{root, rooted, pivot}`; the root moves there at once |
| `machine.name` | `entity`, `name?`, `kind?` (one at least; `""` takes it away) | `{root, rooted, name, kind}` |
| `machine.script` | `entity`, `src`, `vars?` (an object), `name?`, `listen?` | `{root, rooted, script, src, name, listen}` |
| `machine.write_script` (host) | `entity`, `code` (Luau), `name?`, `vars?`, `listen?`, `package?`, `replace?`, `dry_run?` | `{root, rooted, script, added, src, package, name, listen, written, replaced, hooks, others}`: "A script of its own, from code", above |

`machine.move`, `machine.shift`, `machine.copy`, `machine.delete` and `machine.save` take a
machine as a whole: "A machine as a whole", below.

`rooted: true`: the machine had no root and got one (pivot: its lowest body's origin). The
four that change a machine mutate and are allowed in scripts and programs; the reads change
nothing (`every_machine_method_between_ticks_is_state` checks both). `machine.write_script`
writes a file: host, above.

```
call machine.root   {entity: "3v0", name: "crane", kind: "crane", listen: ["impact"]}
call machine.pivot  {entity: "3v0", at: [0.1, 0.05]}
call machine.members {entity: "3v0", with: ["build.Part"]}
call machine.list   {rooted: true}
```

## A machine as a whole

Five methods take a whole machine: any entity of it, as above. They act on its **bound set**
(the root's members when it has one; two machines welded together are one set and go
together) with what holds it: its fasteners and pins, the joints that hold its parts on pins,
its roots and their script entities. The **pivot** is the root's (when its body is in the set),
else the first body's origin. The editor calls the same functions (`machine::whole`).

| Method | Params | Answer |
|---|---|---|
| `machine.move` | `entity`, `to` \| `by` (the pivot, m), `rot` \| `turn` (radians; neither: it keeps its angle), `slide?` | `{root, moved, fraction, pos, rot, blocked_by, turned}` |
| `machine.shift` | `entity`, `delta` (-7..=7, not 0) | `{root, moved, pins, layers [lowest, highest], locked, released}` |
| `machine.copy` | `entity`, `at` \| `by` (where the copy's pivot goes), `turn?` (more than the original's), `layer?` (the copy's lowest) | `{root, of, bodies, map [[original, copy]...], board, pos, rot, layer, left, dropped}` |
| `machine.delete` | `entity` | `{root, bodies, with, connectors, already}` |
| `machine.save` (host) | `entity`, `name`, `package?` (a folder package's id), `doc?`, `dry_run?`, `replace?` | `{kind, path, written, bodies, connectors, scripts, left, replaced, file}` |

- **Move** is rigid about the pivot. Its bodies go where the move takes them; the pins they
  host and the marks of its fasteners follow; **a pin of the board** a part of it turns on and
  the **point of the board** a slide or a spring holds it to come along (their board positions
  change, so the joints hold it where it went). Without `slide` the room is checked for every
  body at its new place, on its layer, with the real shapes, and the move is **refused whole**
  naming what is in the way (`data.blocked_by`); `slide: true` goes along the way and stops at
  the first thing in it (`fraction`, `blocked_by`), as an editor drag does. In a running
  simulation the bodies keep their speed, **turned with the machine** (`turned` counts them):
  a cart rolling right and turned a quarter rolls up. A move that would take any of its parts
  out of the workshop (|x|, |y| ≤ 10 m) is refused as params, naming those parts in
  `data.outside` (nothing is in its way: `blocked_by` names only what is); a slide stops at the
  edge. Non-finite values are refused as params.
- **What hangs on its ropes comes along**: a rope tied to one of its bodies and to a body that
  is not of it (the load on a crane's rope) carries that body, with what is bound to it, as a
  drag of a part carries what is tied to it (the `tied` rule): the load keeps its place under
  the hook and the rope its length, instead of the rope paying out as the machine goes. A rope
  to the board carries nothing (it pays out, as for a part). Refused when a hand holds what
  hangs there (`data.hand`) or it is held to something that cannot move (`data.fixed`, hint:
  delete the rope or the hold first).
- **Shift** moves every body and pin of the board of it `delta` layers, **all or nothing**
  (`build::shift_by` on the bound set): a body in the way on any layer it goes to, or a layer
  past 0..=7, refuses it all, with `blocked_by`.
- **Refused for both**: a hand holding a member (`data.hand`, hint `hand.grab {"player": P,
  "on": false}`), and a machine held to the ground by something that does not move with it (a
  weld or a screw to the bench or a post, a body that cannot move: `data.held_by`, hint
  `build.delete` it first). A pin of the board is no hold: it comes along.
- **Copy** makes the bound set again, with one capture shared with `body.copy`
  (`body::capture_for_copy`): its bodies where a rigid move about the pivot takes them (`turn`
  more), on the layers they had relative to the lowest (`layer` moves the lowest), its fasteners
  and pins with references made new, the joints that hold its parts on pins, **its ropes tied
  between its own bodies** (a crane's stay rope: the same ties, length and drum, drawn again on
  the copy's layers; the copied crane's boom stays up), a root of the same
  name, kind, pivot and `listen`, and its **script entities afresh**: the same `src` and `vars`,
  no other state (no error, no counters a script keeps beyond its vars; `on_spawn` runs at the
  next tick). The joints are **preloaded** (joint.md, "A copy carries its load"): a copy of a loaded
  machine at rest carries its load from its first tick. Velocities are not copied: the copy
  stands still. Its entities are made **in the order of the original's ids**, so the solver
  (which solves joints one after another) meets the copy's joints in the order it meets the
  original's and solves the copy as it solves the original. A rope tied to one of its bodies
  and to something that is not of it (a load, the board) is not copied: `left` lists it.
- **What holds it to the ground is made again on the board**: a pin of the board is a new pin
  of the board at the copied place; **a fastener to a body that cannot move** (the bench, a
  post, a fixed body) holds the copy to a **new point of the board** (`build.BoardPoint`,
  listed in `board`) at the copied place, with the same joint: the bench or the post is not
  copied. So a copy of a chain welded to a post hangs from a point of the board where its
  top weld was made; one point per fastener to the ground.
- **A copy is refused whole**, nothing made: without room for every body on its layer (the
  original counts: a copy on its original's place is refused, one on other layers with `[0,
  0]` is not; a body may be as deep in something that is not of the machine as its original
  rests in it now, and 0.5 mm more, so a machine standing on a floor is copied beside itself on
  that floor however far the solver lets resting bodies sink in: with gv's default settings a
  sled rests 0.8 mm deep), past the workshop's limits of parts or connectors (1 024 each,
  counted as the workshop counts them, `data.max_parts` / `data.max_connectors`), out of the
  workshop. A `layer` outside 0..=7 is refused as params with the way to go (`give a higher
  one` below 0), and one that would put its top layer past 7 with the lowest layers that fit
  (`the machine spans 3 layers: give a lower layer (0..=5)`); any i32 is answered, none panics.
- **Sockets** (`dock.Socket` entities whose hosts are its bodies) are copied with it, free
  (no dock, no request: the tick docks what is in reach); a dock to a plug that is not of it
  is listed in `left`. `machine.move` carries the plugs docked into it, and `machine.save`
  writes its sockets free ([dock.md](dock.md#machines)).
- **Riders** (`whole::riders_of`): plugs docked in its sockets that are bound to
  nothing (a body alone: no fastener, no pin), are on a rope, and whose ropes tie only its
  bodies and such plugs, none the board: **a wire with both plugs in its sockets** (a cart's
  battery wired to its motor). A plug on no rope (a device of its own plugged in) is no rider:
  its dock is `left`. They are no members (`machine.Member`), bind nothing and are not counted in
  `bodies`; `machine.info` lists them (`riders`). **Decided**: a copy takes its riders with
  their ropes (the copy's wire: its plugs free at their seats, docked in the copy's sockets in
  the next tick: the copy runs on its own battery), and `machine.save` writes them (the plugs
  standing at the sockets: the kind is one tied thing, and spawns wired, powered and running).
  A wire with one plug elsewhere (in another machine's or a free battery's socket) rides with
  neither: its dock in the machine's socket is `left`. `machine.move` carries riders
  (the tied set), and so does a shift of a whole machine (`machine.shift`, the hand's and the
  editor's hop of its pivot body: `build::shift_by` with `Rule::Bound` adds them to the group,
  and refuses the hop if one does not fit), so a hopped cart does not leave its wire docked
  across layers, caught on what stands on the layer it left. A copy and a save put each rider
  on the layer of the host of the socket it is docked in (a plug docked across layers by an
  edit included), where the copy's sockets reach it. `machine.delete` leaves them (a deleted socket's plug
  comes out in the next tick, `deleted`).
  `tests/devices.rs`: `a_copy_of_the_cart_takes_its_wire_when_both_plugs_are_in_its_sockets`,
  `a_saved_cart_spawns_wired_powered_and_running` (both fail without riders);
  `tests/machine_riders.rs`: hopped carts (the editor's, the hand's, `machine.shift`) take their
  wire, drive past a block on the layer they left, and copy and save wired and running.
- **Scripts' vars are copied as they are** (agent-friction #132): a string in them that looks
  like a name stays the same string, and an entity id in them still names the original's
  entity. The example scripts keep no ids (they find members by name).
- **Delete** marks every body with `body.Destroy` (as `body.destroy`): the next tick announces
  each with the same `destroyed` signal `body.destroy` gives it one by one (members' signals
  reach the machine's scripts through the relay while they are still there) and removes it
  with what hangs on it; its pins of the board, its roots and their script entities go at the
  end of that tick without a signal (`with`). A body marked already is in `already`; marking
  twice changes nothing.
- **Save** writes the machine as a **kind** (below) into `<package>:/prefabs/kinds/<name>.prefab.json`
  of a **folder package** and refreshes the catalog. `package` is a package's id (`[a-z][a-z0-9_]*`,
  `assets.packages` lists them; default: the one of the scene the game booted): a path, or an id
  that is not mounted, is refused as params and nothing is written. A bundle (the browser's
  draft, an archive) adds no kinds to the catalog, so a save into one is refused (`BAD_STATE`,
  hint: a folder package natively, or `dry_run`); `dry_run: true` returns the file only, to keep.
  It writes a file, not the world: no simulation state changes, it is `host` (refused from
  script hooks) and `no_rollback` (a restore does not take the file back). **It never replaces a
  kind by chance**: a name the catalog has as a machine kind already (one saved before, or a
  device a package ships: `battery`) is refused (`BAD_STATE`, `data.kind`, `data.source`: its
  file), the dry run too, unless `replace: true`; then `replaced` names the file it wrote over
  (null when it replaced nothing). Refused: a name that is a part kind (with `replace` too) or
  not a kind name, a machine held to the ground (a pin of the board, a point
  of the board, the bench: a kind stands on its own, `data.held_by`), two roots in the set. The
  file lists the pivot body first and the rest in the order of their ids (as a copy makes them),
  the bodies named by kind (`rod_11`, `wheel_1`, `wheel_2`...), positions relative to the pivot,
  layers to the lowest, its ropes between its bodies with their drawing (a rope to anything
  else is left out: `left`), the root with `kind: <name>`, the scripts with their vars (a
  string beginning with `@` escaped as `@@`). **Roles are kept**: where two entities share a
  `core.Name` (two lamps named `lamp`), the file must name them apart (`lamp_3`, `lamp_5`: the
  role and the entity's place in the file) and gives each a `core.Name` component with the
  role, so in what `build.spawn` makes of it
  `machine.members {name: "lamp"}` finds both and a script that finds its parts by role works
  (`a_saved_toggle_machine_spawned_from_the_catalog_works_its_lamps`). The root is named by its
  `machine.Machine`, never by a `core.Name`.

```
call machine.move   {entity: "3v0", by: [0.1, 0], turn: 0.5}
call machine.shift  {entity: "3v0", delta: 1}
call machine.copy   {entity: "3v0", by: [0.2, 0], layer: 3}
call machine.delete {entity: "3v0"}
call machine.save   {entity: "3v0", name: "cart", package: "mygame"}
call build.spawn    {kind: "cart", pos: [0.3, 0.1], layer: 2, name: "second"}
```

### Machine kinds

A kind file with **more than one body** (or with a socket) in `prefabs/kinds/` is a **machine
kind** (`catalog::load_machine`); `machine.save` writes one, and a mod can write one by hand. It
holds dynamic bodies (each `physics.RigidBody` + `physics.Collider`, layers relative to the
lowest, 0..=7), sockets (`dock.Socket` entities whose host is a body of the file, free: `plug`
and `joint` null, [dock.md](dock.md#machines)), fasteners (`build.Fastener` + `physics.Joint`), pins hosted by its bodies
(`build.Anchor`) with the joints that lock parts on them, ropes tied to its bodies only
(`build.Cable` of two ties or more with its `physics.Joint` between the last two, and the
stretches of its drawing, one per two ties, a pose and a look each), at most one root
(`machine.Machine`) and its script entities (`machine.Member` naming the root +
`script.Script`). Its bodies are **joined**: bound by fasteners and pins, or tied by its ropes
and by plugs (`dock.Plug`, free, armed) that stand within reach of a free socket of the file
that takes them, on its host's layer (the first tick docks them). A rootless kind whose bodies
are only tied is a **tied set**: the core `wire` (two plugs and a rope between them,
[power.md](power.md), "The devices, as files"); a cart saved with its wire docked holds the
wire by its plugs at its sockets. Every entity is checked when the catalog is built, as a part
kind's are, and the file is skipped with a warning when a body is not joined to the others
("entities[1] 'b' is not joined to entities[0] 'a'"), a reference names no entity of the file, a pin is a pin of the
board, a rope is tied to the board or to no body of the file, an entity is a kit or a point of
the board, or it reaches farther than a kind may.

- **`build.catalog`** lists it like a part with `machine {bodies, connectors, scripts, root,
  layers, rooms [{layer, center, box}]}` (the room of each body, by its relative layer), and
  counts `machines` (left out when there are none: the reply is the one it was).
- **`build.spawn {kind}` makes it whole or not at all**: room for every body on its layer,
  the top layer within 7, **every body inside the workshop** (refused as params with
  `data.outside`, the names of the bodies that would be out: a part spawned outside would be
  removed by the next tick, half a cart left), and the workshop's limits are checked first; a
  refusal spawns nothing.
  Every body becomes a `build.Part` (the part kind its look is, with that kind's sockets; else
  the machine kind) on `layer` + its relative layer; the root is of the kind (`name` names it);
  the reply adds `root`, and `names`: its entities by role (`core.Name` → the first entity of
  that name in `entities`, e.g. a saved stand's `cap`, `slide`, `crank`, `pin`; two of one role,
  as two `housing`s of a motor and a button, give the first: `machine.members {name}` lists
  all of them). The scripts start at the next tick.
- **The parts panel** lists machine kinds under "Machines" (tooltip: its doc, how many parts on
  how many layers); a double click (or Spawn) makes one in the editor, selected as a machine.
  The panel reads the catalog once and again after a UI action, so a kind saved through the
  API shows after the next one.

### In the editor and the hand

- **Selecting a machine**: a second click on the selected part, the inspector's "Whole machine"
  button, or `editor.select {entity, machine: true}` selects the machine the part is in. The
  inspector shows its name, members (parts and scripts) and root; "Just this part" goes back.
  `editor.state` says `machine_root` for a selected part of a rooted machine and, for a
  machine, `what: "machine"` with `machine {root, name, kind, bodies, scripts, members,
  connectors, pivot_body}`. The overlay outlines every member.
- **Editing it** (stasis): a drag moves the whole machine along the way (`machine.move` with
  `slide`, with the editor's check), the turn buttons and keys turn it about its pivot, the
  layer buttons and keys shift it, Duplicate copies it beside itself (right, left, below or
  above, k times its width or height and a centimetre, k = 1..3: the first with room) and
  selects the copy as a machine, Delete removes it at once (stasis runs no tick: no signals, as the editor's delete
  of a part). Escape goes back to the part, a click on nothing selects nothing.
- **The hop** (`hand.hop` while holding a part) takes what the held part carries, as before (a
  chassis its wheels; a wheel comes off its axle). It takes **the whole machine** only when the
  held part is the machine's **pivot body**: the handle of a machine is its pivot.

## Hostile input

- **Refused where written** (`Component::check_invariants`, so `entity.set`, `entity.spawn`,
  `entity.patch`, scene files and snapshot images alike): a pivot that is not finite (`1e39`
  reads as infinity in an f32) or farther than 20 m from its body's origin (the distance: 15 m
  along both axes is 21 m and refused), a name or kind
  over 64 bytes or with a control character, an unknown signal in `listen`, a signal twice. A
  scene that holds one spawns nothing.
- **Repaired by the next pass, with one warning** (target `machine`, one line per kind of
  repair a pass, naming up to eight entities): a `machine.Machine` on a body or a connector, a
  `machine.Member` on a root or on a connector, members naming a dead root, no root or
  themselves (bodies let go, script entities despawned), a pivot on another machine's member
  or on no body (moved to the root's lowest body), two roots naming one loose body (the lower
  takes it, the other has no body and goes), a cycle of roots, more than 2 048 bodies. A root
  whose pivot body is dead and that has no bodies goes with an info line, as when its last
  body is destroyed.
- Nothing panics, nothing non-finite is stored
  (`hostile_data_is_repaired_by_the_next_tick_with_one_warning`,
  `values_a_machine_cannot_hold_are_refused`).

## Determinism

- Everything a machine is lives in `machine.Machine` and `machine.Member`; the pass sorts
  every list it walks (roots, members, the graph, each level of the search), so its answer
  does not depend on store order. The member index (root → members, for the relay and the
  API) and the tracker's versions are runtime, keyed on store versions, rebuilt after a
  restore: the same stores give the same answer whatever was asked before
  (`the_member_index_follows_every_store_it_reads`).
- The signals are born inside a tick (principle 5): the methods between ticks write
  components only; the next tick tracks.
- Every tracking case runs with an image kept after every tick, and from each image the rest
  of the run gives the uninterrupted run's hashes and signals, natively and in wasm. A run with
  gravity, a script and a weld broken has a pinned hash (`MACHINE_RUN_HASH`), the same in both.
- **A machine as a whole is state too**: each of `machine.move`, `shift`, `copy`, `delete` and a
  machine kind's `build.spawn`, called between ticks, gives the same 40 ticks of hashes after a
  restore (`every_whole_machine_method_between_ticks_is_state`; `machine.save` and
  `build.catalog` change no hash), and a session that moves, copies, shifts and deletes carts
  while they run under gravity gives the uninterrupted run's hashes when restored at every
  tick (`a_session_of_whole_machine_edits_is_the_same_after_a_restore_at_every_tick`), natively
  and in wasm.
- **A written script is a file, not state**: `machine.write_script` writes the script entity
  (state, as `machine.script` does) and the file; the compiled code is the VM's cache, which a
  restore drops and compiles again from the file. A restore after a write runs as the
  uninterrupted run (`an_agent_writes_a_machine_script_that_drives_its_motor`). A refused
  write, and its check of the code (top-level code cannot touch the world), change no hash.
- **A world without machines hashes as it did before the plugin**: a snapshot skips empty
  columns. The `bound` rule does not go through the ground, which the digest of
  `connected_set` against the old grouping functions records (`CONNECTED_DIGEST`, joint.md);
  no system asks `bound`, so no motion depends on it.

## Cost

Measured in the test profile (the game's own code unoptimized) with the engine's per-system
clock, the mean over 60 frames, lowest of three runs (`what_machines_cost_a_tick`; native
measured again in December 2026, wasm the last measurement). "The five": `machine.track`,
`machine.follow`, and what a pass adds to `build.prepare`, `joint.stress` and
`script.signals`.

| World | native | wasm (node) | the bound the test holds |
|---|---|---|---|
| no machine: `machine.track` / `machine.follow` | 0.0010 / 0.0002 ms | 0.0027 / 0.0009 ms | 0.03 ms |
| 100 machines of 10 blocks at rest: track / follow | 0.0008 / 0.0076 ms | 0.0027 / 0.0109 ms | 0.03 / 0.15 ms |
| one machine of 1 024 blocks at rest: track / follow | 0.0009 / 0.0009 ms | 0.0021 / 0.0033 ms | 0.03 ms |
| 100 machines whose middle welds break and are made by turns, every tick (500 bodies leave or join a tick): what the passes add | 3.4 ms a tick | 3.5 ms a tick | 35 ms |
| 1 024 blocks, the middle weld broken and made by turns (512 leave or join a tick) | 2.7 ms a tick | 2.8 ms a tick | 30 ms |

- **At rest nothing runs**: the track compares eight versions and returns; the follow looks at
  each root's pivot body and writes nothing. Over 600 ticks of 100 sleeping machines (ten with
  scripts listening for impacts) and of the 1 024-block machine, no store the track reads is
  written, no pass runs and no root moves (`machines_at_rest_write_nothing_and_run_no_pass`).
- **A pass is the whole world's**: about 3 µs a member in the test profile (a pass over the
  1 024-block machine alone, timed with `std::time` around `machine::track`: 2.5 to 3.3 ms). It
  runs only in a tick in
  which something was bound or unbound (or written as data), not while things move, bend, are
  gripped or driven. `connected_set` is not asked per body: one graph of the bound rule is
  built per pass (an adjacency list, the fasteners and pins once), and the search over it is
  one walk.
- **A machine as a whole adds no system.** The five methods run between ticks; what they cost
  is the call (timed around `app.call`, outside the per-system clock) and the tick after it
  (the per-system clock), for a cart (4 bodies) and a machine of 500 welded blocks, test
  profile, native (December 2026) / wasm under node (the last measurement)
  (`what_whole_machine_edits_cost`; bounds asserted, about fifteen times the largest
  measured: 20 ms and 1.5 s a call, 1.5 ms a tick at rest):

  | Method | the call, cart | the call, 500 blocks | the tick after (500): the five / the whole tick, native; wasm |
  |---|---|---|---|
  | `machine.move` (a turn, room checked with shapes) | 0.21 / 0.25 ms | 9.1 / 29.4 ms | 0.11 / 5.6 ms; 0.13 / 8.4 ms |
  | `machine.shift` | 0.08 / 0.17 ms | 8.8 / 14.0 ms | 0.11 / 6.3 ms; 0.14 / 8.7 ms |
  | `machine.copy` (capture, spawn, preload) | 0.85 / 1.32 ms | 83 / 96 ms | 2.43 / 14.2 ms; 5.36 / 22.7 ms (the pass that roots the copy runs in `build.prepare`) |
  | `machine.delete` (a mark) | 0.04 / 0.10 ms | 3.6 / 5.6 ms | 0.20 / 33.1 ms; 0.24 / 47.0 ms (the 500 bodies leave the physics world) |

  Once the bodies sleep after the edits, 60 ticks at rest run no machine pass, write none of
  the stores the pass reads and move nothing; the five cost at most 0.009 / 0.06 ms (cart) and
  0.11 / 0.17 ms (500 blocks) a tick.
- **A sliding move costs what it moves** (`a_sliding_move_of_a_machine_costs_what_it_moves`,
  the editor's drag of a machine): each body is checked at each sample of the way against the
  bodies near it, from a grid of boxes built once a call with the machine's own left out
  (`gv_physics::layers::Boxes`, `blocker_depths_among`; editor.md). `machine.move {slide: true}`
  of 256 / 1 024 welded blocks by 0.3 m: 24 / 126 ms native, test profile (5.3 times for 4 times
  the bodies; the bound asserted: under 8 times and 1.5 s). It was 0.32 / 4.9 s while every
  check walked every body and every joint of the world. A move of 1 024 blocks without slide
  (a turn, room checked with shapes): 50 ms (`what_a_machine_of_1024_bodies_costs_to_move_and_copy`).

## Tests

- `apps/gravivarg/tests/machine.rs` (21, native and wasm): each tracking case with a restore at
  every tick (a body joins, one cut off leaves and comes back; the nearest member and the
  lower root; two machines welded keep their members and scripts; the pivot body destroyed; no
  bodies left; a member made fixed and the ground), the track against `connected_set` on 100
  random assemblies, hostile data (eleven cases) and refused values (a scene file too), a
  machine in a scene file, 2 049 bodies, every method between ticks, what the methods answer
  and refuse, the relay, the two example scripts, a bending weld, a world at rest, the cost,
  the member index, the pinned hash.
- `apps/gravivarg/tests/machine_whole.rs` (21, native and wasm): a move rigid about the pivot
  with its pins of the board, refused with what is in the way (and sliding, out of the
  workshop, held to a post), velocities turned in a running simulation, a hand holding a member,
  the hop from the pivot body and from another, a shift all or nothing, a copy (by, turned, on
  other layers; root, names, scripts with their vars, axles), refused whole (room, layers,
  limits), what holds to the ground made again on the board, the loaded chain of 64 copied in
  both rigs, a delete with the signals of `body.destroy`, a saved cart spawned whole and refused
  whole, the `machine_spare.lua` script, every method between ticks, a session of moves,
  copies, shifts and deletes restored at every tick, the editor's machine selection (clicks,
  drag, buttons, Escape) and the saved cart in the parts panel, the cost; a script written
  from code that drives its motor (the same after a restore; written again under its name,
  another machine's file only with `replace`), code that does not load refused with its line
  (and the hostile params, a bundle, no package, `dry_run`), and a machine saved with its
  written script spawned in another engine, running it.
- `apps/gravivarg/tests/machine_play.rs` (18, native and wasm; a player and a builder): a crane whose stay rope holds its boom up, copied, saved, shifted and
  moved with it; its load on a rope carried by a whole-machine drag as by a part drag; a kind
  spawned at the edge refused whole; a saved cart refused where it does not fit; a copy of a
  copy of a copy the same machine; scripts of copies; what belongs to what as a player builds
  and takes apart; the hop with each part held; loaded welds (limits a tenth over their rest
  load) after moves, shifts and a neighbour deleted in both rigs, after copies and spawned
  kinds, parked and rolling, with the workshop's settings; with gv's defaults a copy on the
  floor breaks what its original rebuilt from its components breaks (Known limits); a rolling
  cart turned; a drag to the edge; undo of every edit of a
  selected machine; a sign on a post copied; the loaded cart hung from a post copied; a sled
  copied beside itself on the floor in both rigs.
- `apps/gravivarg/tests/machine_rules.rs` (11, native and wasm): a save into a draft bundle
  refused (`dry_run` gives the file); a move out of the workshop names its parts in `outside`;
  `machine.list` takes every limit its schema allows; the engine crates name no game system;
  the gv_physics primitives are tested and documented there; a copy, a duplicate and a saved
  kind make the same machine (roles kept); a saved toggle machine works its lamps; the log says
  why a part left; any i32 layer of a copy refused without a panic, with the right way; a pivot
  21 m away refused.
- `apps/gravivarg/tests/machine_state.rs` (17, native and wasm): extreme numbers, any entity
  and raw data refused or repaired without a panic (and the same after a restore at every
  tick; `machine.write_script`'s dry run too); `machine.save` and `machine.write_script` take
  only a package id (and a script name that is no path), writing nothing; a kind with a
  connector pointing outside it skipped; 2 049 bodies; a long session of everything machines do, the same with and without
  frames (`golden_machine_session_is_the_same_with_and_without_frames`, digest pinned), after a
  restore at every tick and through `project.save` / `project.open`; 100 machines asleep write
  nothing a world without machines does not, and that world writes only `core.Transform2D`;
  every kind of entity through a capture; a loaded chain's copy after a restore; worlds without
  machines unchanged by the plugin; what 1 024 bodies cost to move and copy, the relay with fifty
  scripts, a sliding move that costs what it moves.
- `apps/gravivarg/tests/catalog.rs`: machine kinds refused (not bound, a reference to no
  entity of the file, a pin of the board); `kinds_data.rs`: two loose bodies are skipped as
  "not bound" (they were "a kind is one body").
- `apps/gravivarg/tests/joint_state.rs`: `the_ground_joins_no_machines` and the digests.
- `crates/gv_script/tests/relay.rs`: `data_with_its_own_member_keeps_it`.
- `apps/gravivarg/tests/api_results.rs`: every method answers what it declares.

## Known limits

- **What is made between ticks joins at the next tick**: until then `machine.info` on the new
  body answers its bound set with the other machine's root in `roots`, and the methods that
  would root it refuse (with that hint).
- A destroyed member gets no `member_removed` (the scripts hear `destroyed`).
- A member made fixed by data leaves with `why: "fixed"`; if it was the last body, the root
  goes with a warning (its pivot body is alive but cannot move).
- A pass is the whole world's (above); an incremental pass (only the sets whose connectors
  changed) is the way down if many large machines change often.
- **A copy's scripts keep their vars as they are** (agent-friction #132): an entity id in a
  var names the original's entity, so a script that keeps ids in its vars works on the
  original from the copy. Keep names, not ids (the example scripts do).
- **A machine held to the ground** is not moved or shifted as a whole (delete the hold first)
  and not saved as a kind; it is copied (the hold made again on the board) and deleted.
- **A machine kind is saved into a folder package** natively; a draft bundle (the browser) adds
  no kinds to the catalog, so there `dry_run` returns the file to keep.
- **A written script is a file of a folder package** (`machine.write_script`), as a saved kind
  is: in the browser (a draft bundle is the only place it can write) only `dry_run` checks the
  code. The file stays when its machine is deleted, and a later write to its name needs
  `replace: true`; nothing removes a written script but the file system.
- **The editor's Delete of a machine sends no signals** (stasis runs no tick, as for a part);
  `machine.delete` between ticks does.
- **A copy's contacts start cold** (joint.md, "A copy carries its load"): with gv's default
  settings (not the workshop's) a copy of a loaded cart on the floor breaks welds whose limits
  are a tenth over their rest load, as the original does when its physics world is rebuilt
  from its components; the solver's warm state is no component.
- **A sliding move at the edge** names its own parts that would leave as what stopped it
  (`blocked_by`, as a part's drag does); a move without slide names them in `outside`.
- **`machine.save` without `package` writes into the package of the booted scene**: natively
  that is `packages/core` of the source tree, so an agent's save of a new kind lands in the
  repository (one the catalog has already, such as the core `battery`, is refused without
  `replace: true`). Give `package` (a mod of your own, or a `--packages` copy, a folder
  anywhere: the node engine mounts it too), or `dry_run: true`
  ([agent-friction.md](../agent-friction.md) 174; the proposal: refuse the default without an
  explicit package).
- **Two entities of one role in a saved kind** (two devices' `housing`s) are named apart in the
  file (`housing_3`, `housing_7`) and keep the role as `core.Name`; `build.spawn`'s `names` gives
  the first of each role, `machine.members {name}` lists them all (agent-friction.md 176).
