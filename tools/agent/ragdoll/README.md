# Ragdoll

A QWOP-style robot seen from the side, built by an agent through gv-mcp (December 2026) to see
how agents make simple machines: ten workshop parts, motors at the hips and knees, arms on free
axles, and a machine script that turns keys into motor speeds.

- **Far leg** (dark): thigh on layer 3, calf and foot on layer 2. **Near leg** (light): thigh on
  layer 5, calf and foot on layer 6. Torso (orange `rod_7`) and head (`gear_12`) on layer 4. Each
  limb has a layer of its own, so the legs pass each other as a runner's do.
- **Keys** (while the world runs): `A` / `D` swing the thighs, one forward and the other back;
  `J` / `L` bend and straighten the knees. A joint nobody drives holds where it is. Short taps:
  A, wait, D, wait... shuffles it forward. It falls easily, as a ragdoll should.
- Motors: 1.5 rad/s, 0.02 N·m while driven; soft limits of ±1.7 rad at the hips, knees bend
  backwards only (to -2.4 rad). The feet are `rod_7`: with `rod_5` feet it falls within two
  strides.

## Files

| File | What |
|---|---|
| `build.luau` | The program that builds it (MCP `run {code}` with the file's text, in the workshop as it boots) |
| `motor_keys.lua` | The controller: a machine script that reads `input.State` and drives motors through `build.motor`. Generic: `vars.joints` (parent and child roles, limits), `vars.keys` (key → joint → ±1), `speed`, `torque`, `idle` ("hold" or "free"). It finds its motors by the parts' names, so a copy and a saved kind drive their own |
| `ragdoll.prefab.json` | The robot as `machine.save` wrote it: a machine kind (`ragdoll`), its parts painted and named, its script with its vars |

## Use it

The script must be a file in a mounted package for `machine.script {src}`:

```
cp tools/agent/ragdoll/motor_keys.lua packages/core/scripts/            # the controller
cp tools/agent/ragdoll/ragdoll.prefab.json packages/core/prefabs/kinds/  # optional: the kind
```

then run `build.luau` through gv-mcp, or `build.spawn {kind: "ragdoll", pos: [-0.06, 0.006],
layer: 2}` with the kind installed. (Neither is in `packages/` in the repo: a new kind changes
the catalog the tests and goldens read.) An agent without file tools can send the
controller's text with `machine.write_script {entity, code}` instead (24ccddd,
[machine.md](../../../docs/systems/machine.md)).

Don't spawn the kind from the editor's Parts window: it puts the kind's first body (a foot) at
the middle of the view, the head meets the ceiling, and the spot it settles on is past the end
of the bench ([agent-friction.md](../../../docs/agent-friction.md) 187).

## What got in the way

`docs/agent-friction.md` 185 to 191: no script from the API (fixed since by
`machine.write_script`), a hinge's `a`/`b` swapped between `joint.make` and `joint.info`, the
Parts window's spot for a tall kind, motors listed by kind and id, script vars carrying stale
ids into copies, no list of the keys the hand leaves free, and where release builds keep
projects.
