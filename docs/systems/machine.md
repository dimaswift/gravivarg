# Machine: what a machine is, who belongs to it, its scripts (apps/gravivarg)

## Purpose

A **machine** is a set of bodies bound together: three rods welded together are one, and
nobody has to group them. It is the unit a player and an agent name, script, and (part C)
move, copy, delete and save as a whole. This is stage 5 of
[ADR 0009](../adr/0009-core-entities.md) (§5), part B: what a machine is, its root, membership
that follows connectivity, scripts that hear every member, and the methods that read and name
machines. Part A built the groundwork (the relay, `capture_entities`, `body.copy`); part C
moves, shifts, copies, deletes and saves machines and brings the editor's machine selection.

- `apps/gravivarg/src/machine.rs`: the `machine` plugin: the components, the member index,
  the relay, the root's follow (Tick 540).
- `apps/gravivarg/src/machine/track.rs`: `machine::track` (Tick 532, and from `build::tidy`),
  the graph of the bound rule (`machine::Graph`).
- `apps/gravivarg/src/machine/api.rs`: the API group `machine` (8 methods).
- `apps/gravivarg/src/results.rs`: what the methods answer (`Machine*`).
- `packages/core/scripts/machine_impacts.lua`, `machine_toggle.lua`: two example scripts.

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

## API

All take `entity`: any entity of the machine. A body bound since the last tick to a rooted
machine "joins it at the next tick": the methods that would root it refuse with that hint
(`sim.step 1`, or call it on the root). The ground (a body that cannot move), a hand, a set past
2 048 bodies, a script entity whose machine is gone and an entity that is no body, connector or
machine are refused with what to give instead.

| Method | Params | Answer |
|---|---|---|
| `machine.info` | `entity` | `{root, name, kind, pivot {body, local, at}, rot, listen, bodies, scripts, connectors, bound, roots, cut}` (`root` null and only the bound set for a machine without one; `bound`: bodies bound to it, other machines' included; `roots`: every root among them) |
| `machine.list` | `rooted?`, `name?`, `limit?` (1..=2048, default 256) | `{machines: [{root, name, kind, body, bodies, scripts}], count, truncated}`: the rooted ones by root, then the bound sets of two or more bodies that have none (`root` null, `body` its lowest) |
| `machine.members` | `entity`, `name?` (`core.Name`), `with?` (component names, all of them) | `{root, members: [{entity, name, kind, body, script}], count}`: bodies and script entities, sorted; unknown component names are refused with the names meant |
| `machine.bounds` | `entity` | `{root, min, max, bodies, without, layers [lowest, highest]}`: the union of the bodies' tight collider boxes (`without`: bodies whose shape has no box yet) |
| `machine.root` | `entity`, `name?`, `kind?`, `pivot?` (a body of it; default its lowest), `local?` \| `at?`, `listen?` | `{root, name, kind, pivot, bodies}`; refused when it has a root already |
| `machine.pivot` | `entity`, `body?` (default the entity when it is a body of it, else the pivot's body), `local?` \| `at?` | `{root, rooted, pivot}`; the root moves there at once |
| `machine.name` | `entity`, `name?`, `kind?` (one at least; `""` takes it away) | `{root, rooted, name, kind}` |
| `machine.script` | `entity`, `src`, `vars?` (an object), `name?`, `listen?` | `{root, rooted, script, src, name, listen}` |

`rooted: true`: the machine had no root and got one (pivot: its lowest body's origin). The
four that change a machine mutate and are allowed in scripts and programs; the reads change
nothing (`every_machine_method_between_ticks_is_state` checks both).

```
call machine.root   {entity: "3v0", name: "crane", kind: "crane", listen: ["impact"]}
call machine.pivot  {entity: "3v0", at: [0.1, 0.05]}
call machine.members {entity: "3v0", with: ["build.Part"]}
call machine.list   {rooted: true}
```

## Hostile input

- **Refused where written** (`Component::check_invariants`, so `entity.set`, `entity.spawn`,
  `entity.patch`, scene files and snapshot images alike): a pivot that is not finite (`1e39`
  reads as infinity in an f32) or farther than 20 m from its body's origin, a name or kind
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
- **Goldens.** Adding the components changed no golden (a snapshot skips empty columns). The
  `bound` rule changed (the ground) and with it the digest of `connected_set` against the old
  functions (`CONNECTED_DIGEST`, joint.md); no system asks `bound`, so no motion changed.

## Cost

Measured in the test profile (the game's own code unoptimized) with the engine's per-system
clock, the mean over 60 frames, lowest of three runs (`what_machines_cost_a_tick`). "The
five": `machine.track`, `machine.follow`, and what a pass adds to `build.prepare`,
`joint.stress` and `script.signals`.

| World | native | wasm (node) | the bound the test holds |
|---|---|---|---|
| no machine: `machine.track` / `machine.follow` | 0.0019 / 0.0004 ms | 0.0027 / 0.0009 ms | 0.03 ms |
| 100 machines of 10 blocks at rest: track / follow | 0.0015 / 0.0088 ms | 0.0027 / 0.0109 ms | 0.03 / 0.15 ms |
| one machine of 1 024 blocks at rest: track / follow | 0.0017 / 0.0021 ms | 0.0021 / 0.0033 ms | 0.03 ms |
| 100 machines whose middle welds break and are made by turns, every tick (500 bodies leave or join a tick): what the passes add | 3.4 ms a tick | 3.5 ms a tick | 35 ms |
| 1 024 blocks, the middle weld broken and made by turns (512 leave or join a tick) | 2.8 ms a tick | 2.8 ms a tick | 30 ms |

- **At rest nothing runs**: the track compares eight versions and returns; the follow looks at
  each root's pivot body and writes nothing. Over 600 ticks of 100 sleeping machines (ten with
  scripts listening for impacts) and of the 1 024-block machine, no store the track reads is
  written, no pass runs and no root moves (`machines_at_rest_write_nothing_and_run_no_pass`).
- **A pass is the whole world's**: about 3 µs a member in the test profile (a pass over the
  1 024-block machine alone, timed with `std::time` around `machine::track` while this was
  built: 2.5 to 3.3 ms; it was 5 ms before the stores were borrowed once and the graph became
  an adjacency list). It runs only in a tick in
  which something was bound or unbound (or written as data), not while things move, bend, are
  gripped or driven. `connected_set` is not asked per body: one graph of the bound rule is
  built per pass (an adjacency list, the fasteners and pins once), and the search over it is
  one walk.
- `build.follow` was not touched (it places the looks of connectors as before).

## Tests

- `apps/gravivarg/tests/machine.rs` (21, native and wasm): each tracking case with a restore at
  every tick (a body joins, one cut off leaves and comes back; the nearest member and the
  lower root; two machines welded keep their members and scripts; the pivot body destroyed; no
  bodies left; a member made fixed and the ground), the track against `connected_set` on 100
  random assemblies, hostile data (eleven cases) and refused values (a scene file too), a
  machine in a scene file, 2 049 bodies, every method between ticks, what the methods answer
  and refuse, the relay, the two example scripts, a bending weld, a world at rest, the cost,
  the member index, the pinned hash.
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
- Not yet (part C): `machine.move`, `shift`, `copy`, `delete`, `save`, the editor's machine
  selection and the hop taking a machine.
