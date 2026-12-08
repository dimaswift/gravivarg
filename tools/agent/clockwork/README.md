# Clockwork

A wind-up clock movement for gravivarg, packaged as an asset bundle (`clockwork`, 1.0.0, needs
`core >= 0.1` for its gear parts).

![The dial](textures/dial.png)

A **mainspring** drives a brass **z12 pinion**. The pinion turns the **z32 great wheel**, which
carries the **hand**: one wheel turn is one hour on the dial. The hand's crank drives a
**slider-crank hammer** that strikes a bell once a turn, and an **escapement** beats 12 times a
turn. As the pinion turns it unwinds the spring (4 pinion turns per spring turn). Below 2 turns
the spring's torque falls (to 35 % at the end), and at 0 the train stops with a clank. Everything
is physics: the gears mesh through their tooth colliders, and the hammer rides a prismatic rail.

## Use it

```lua
-- an agent (MCP `run`, code mode), after bundle.import / bundle.download:
local clock = script.call{package = "clockwork", ["function"] = "build", args = {0, 0}}.result
script.call{package = "clockwork", ["function"] = "wind", args = {clock, 6}}
gv.step(600)
print(script.call{package = "clockwork", ["function"] = "state", args = {clock}}.result.time)
```

```lua
-- any other package's hook (entity or mod script):
function on_tick(self)
	local clockwork = gv.import("clockwork")
	if clockwork.state(self.vars.clock).wound < 1 then clockwork.wind(self.vars.clock, 6) end
end
```

Or boot an engine straight into a wound clock:
`gravivarg --bundle=clockwork.gvpk --scene=clockwork:/scenes/clock.scene.json`.

## API (`gv.import("clockwork")`, `script.call {package: "clockwork", ...}`)

| Function | Does |
|---|---|
| `build(x?, y?, wound?)` | Spawns a clock at (x, y) metres and returns its **movement** entity, the id every other function takes. It also sets `physics.Settings` for centimetre parts (`length_unit` 0.05, 8 solver iterations). Keep clocks at least 0.3 m apart, or their gears mesh. |
| `find()` | Every clockwork movement in the world. |
| `wind(id, turns?)` | Winds the spring (default: full, `CAPACITY` = 12 turns) and plays the ratchet. |
| `set_speed(id, rad_s)` | Sets the escapement rate: the pinion's speed while the spring drives it, 0.5 to 12 rad/s (default 6; the hand then turns at 6 × 12/32 = 2.25 rad/s). |
| `stop(id)`, `start(id)` | Holds the train or lets it run again. The spring keeps its wind. |
| `time(id)` | `"H:MM"`, the time the hand shows. It starts at 12:00. |
| `state(id)` | `{wound, capacity, speed, running, stopped, turns, beats, strikes, winds, time}`. |

Changes are signals to the movement entity: from a hook they apply in the same tick, and through
`script.call` before the reply. Wrong arguments raise errors that say what is expected.

## Sounds and looks

- `sounds/tick.wav` (each escapement beat), `sounds/strike.wav` (the hammer on the bell),
  `sounds/wind.wav` (the winding ratchet) and `sounds/rundown.wav` (the spring running out) were
  rendered in the engine from its synths (`audio.render_offline`). The movement's
  `audio.Emitter` plays them on the signals `tick`, `strike`, `wind` and `rundown`.
- The parts use procedural materials: a `pm/wood` plate, `pm/brass` gears, a `pm/copper` hammer
  and a `pm/aluminium` con-rod. `textures/dial.png` is the dial face: this README shows it. The
  engine's renderer draws procedural materials only, so the PNG is not drawn on the machine.

## State and determinism

A clock's state lives in its movement entity's `script.Script` vars: wound, speed, turns, beats,
strikes and the rest. Snapshots, saves and replays keep it, and the same calls give the same
state hash natively and in the browser. The mod itself keeps nothing.

## Files

`scripts/main.lua` (the api), `scripts/movement.lua` (spring, escapement, hammer),
`prefabs/clock.prefab.json` (the machine), `scenes/clock.scene.json` (one wound clock),
`sounds/*.wav`, `textures/dial.png`, this README.
