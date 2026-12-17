# Power: circuits of batteries, lamps, electric motors and switches (apps/gravivarg)

## Purpose

A **net** is everything plugged together: sockets joined by wires and closed switches. Every
device on a net stands between its node and one common return (a wire carries both poles), so
the devices of a net are in parallel and the net has one voltage. A battery lights a lamp, runs
a motor and drains; a motor turned by hand is a generator and charges a battery; a switch opens
a circuit; a wire pulled out stops what it fed. Designed in
[ADR 0009](../adr/0009-core-entities.md) §7, on top of docks and watches ([dock.md](dock.md),
[sense.md](sense.md)).

- `apps/gravivarg/src/power.rs`: the `power` plugin: six components, the systems `power.solve`
  (Tick 210, before the step) and `power.book` (Tick 515, after it), the hand's `use` on switches and electric motors (`use_near`), what machines do
  with power state (`reset_copied`, `free_json`).
- `apps/gravivarg/src/power/api.rs`: the API group `power` (4 methods).
- `apps/gravivarg/src/results.rs`: what the methods answer (`Power*`); `PowerPin` in the motor
  rows of `build.state`, `build.motors`, `build.motor`, the editor's axles.
- `packages/core/tables/effects.json`: the effects `switch` (a click) and `power_spark` (a
  plug pulled out under current).
- `packages/core/ui/motors.ui.json`, `inspector.ui.json`: an electric motor's throttle.

**Mechanisms only.** No Rust names a device (principle 1): a battery is a part with
`power.Source` and a socket with `power.Port`; a lamp a part with `power.Load`; an electric
motor a motor pin with `power.Motor`; a button a sprung slide with `power.Switch` and a
`sense.Watch` that sets it; a fuse a switch whose watch reads its own current. The tests make
every one of them from plain parts with components put on them (`tests/powers/mod.rs`); the
core package has five of them as kind files (below: "The devices, as files").

**Looked at** (headless, the workshop scene at its own camera): a battery block and a lamp block
on layer 1, each a socket with a port on its top edge, two marbles made plugs and wired by
`power.wire`, a switch block between them, a drum on an electric motor pin on the battery's
node. The plugs stand in the green slots, the rope between them drawn as a tan line; the
Motors panel says `< Off >  drum 56v0 8.9 V 5.9` with `>` lit. With the lamp's plug pulled
out the marble lifts off its slot and the rope slants up to it; the switch closed again, a
`sense.Watch` on the lamp's `power.Load /on` that sets its `effect.Stream /on` (an `arc`)
lights the lamp block with a white core in a blue halo: a lamp that glows is data too.

## Components

| Component | On | Fields |
|---|---|---|
| `power.Port` | a `dock.Socket` entity | `node`: the node a wire docked in this socket joins (any entity: a label; by custom the device's body) |
| `power.Wire` | a rope (the cable `power.wire` makes) | `a`, `b`: its two plugs (bodies with `dock.Plug`, not the same); state `current` (A, ≥ 0) |
| `power.Source` | any entity (a battery's body) | `voltage` (EMF full, 0..=1000 V), `resistance` ((0, 1e9] Ω), `capacity` ((0, 1e9] C; 3600 C = 1 A·h), `charge` (0..=capacity C), `node`; state `volts`, `current` (+ delivering, − charging) |
| `power.Load` | any entity (a lamp's body) | `resistance`, `rated` ((0, 1000] V), `node`; state `volts`, `current`, `on`, `count` |
| `power.Motor` | a motor pin (`build.Anchor`) | `k` (torque constant, 1e-3..=1000 V·s/rad = N·m/A), `resistance` (winding), `rated`, `throttle` (−1..=1, default 1), `idle` (`hold`, default, or `free`), `node`; state `volts`, `current` (+ motoring, − generating), `speed` (rad/s, the part against the pin's host), `on`, `count` |
| `power.Switch` | any entity (a rocker's body, a button's slide joint, a fuse) | `a`, `b` (two nodes, not the same), `closed` (default false); state `current` (A, ≥ 0), `seen` (`closed` as the last tick saw it; null: not yet) |

Every range is enforced when the component is read (`entity.set`, `entity.patch`, scene and
kind files, snapshots): out of range, NaN or an unknown field is INVALID_PARAMS with the rule
(`power.Source: charge 120 must be within 0..=capacity (100) C`). Resistances are floored at
1e-3 Ω where they are divided by.

- **A battery's EMF falls as it drains**: full it is `voltage`; at a tenth of its capacity
  85 % of it, linear in between; below a tenth it falls linearly to 0 at empty (`power::emf`).
  A 9 V battery: 9 V full, 8.25 V half, 7.65 V at a tenth, 0 empty.
- **A node** is only a name. The custom: a device's body is its node, its sockets' ports name
  it; a socket of a lamp with two sockets names the lamp too (both join the same node).

## The solve: `power.solve` (Tick 210) and `power.book` (Tick 515)

Two passes a tick over the same nets. **`power.solve`** runs after the docks (205: who is
plugged in) and the watches (207: a button's switch), before physics (490), with the speeds
the step starts at: it decides what the step needs (the drives of the motor pins, steps 4 to 6
below without the currents). **`power.book`** runs after the step and its write-back (510),
before `build.follow` (520) and the joints' stress (530), with the speeds the step ended at:
it books what flowed in the step (steps 2, 3 and the currents of 5). Each runs only when
running could write something (below, "Quiet").

Why two: a motor's drive is implicit in the step (its torque is the one for the speed the step
ends at). Booked with the speed it started at, a rotor flicked to 10 rad/s and stopped by its
generator's drive within the step lit its lamp for the whole tick: 80 times the energy it had
(`a_generator_spun_and_let_go_gives_its_lamp_no_more_than_its_wheel_loses`, and a motor
flicked past its speed charged its battery with 28 times what the flick gave). Booked with the
speed it ended at, the energy booked is never more than the rotor gave up (the implicit step
loses the rest, it creates none). In a steady state the two are the same.

1. **The nets** (derived, never state). Vertices: every node named by a port, a device or a
   switch, and every wire; in entity order. Edges: each wire's plug docked in a socket with a
   port (wire to that port's node; the pair must be consistent: the plug names the socket and
   the socket the plug), each closed switch (`a` to `b`), wires then switches in entity
   order. A search from each lowest unvisited vertex gives the nets (each named by its lowest
   vertex) and the **bridges** (the edges no loop runs through). A net with no device and no
   edge is dropped. Hostile data is repaired first, with one warning each (`log.tail {target:
   "power"}`): a `power.Motor` on what is no pin and a `power.Port` on what is no socket are
   removed.
2. **Each net's voltage** by Millman's theorem: V = Σ(E/R_s + t·k·ω/R_m) / Σ(1/R_s + 1/R_l +
   t²/R_m) over its sources (EMF E behind R_s), loads (R_l) and motors (throttle t, back-EMF
   k·ω behind R_m). A net whose conductance is 1e-12 S or less has no voltage (skipped: 0 V,
   nothing flows); a net with conductance but no EMF has 0 V (a lamp alone); a net without a
   battery still solves (a generator and a lamp).
3. **What each device does** (booked): a source gives (E − V)/R_s and its charge moves by
   current × dt (kept within 0..=capacity: a battery charges when the current is negative); a
   load draws V/R_l; a motor draws t·V/R_m − t·k·ω/R_m (negative: it generates) and its
   `speed` is ω. Currents under 1e-12 A are 0. Each writes only what changed.
4. **Powered**: a load is `on` when its net is solved and |V| ≥ `rated` / 10; a motor when the
   **rest of its net** gives it that much (the Thevenin voltage with its own terms left out:
   a motor alone on its net, turned, has its back-EMF across it but is not powered; nor is a
   generator by the lamp it lights). It flips after 3 ticks in a row on the other side
   (`count`): `power_on` / `power_off {volts}` to the device.
5. **Switches and wires**: (booked) a bridge carries what the devices below it put in (the sum
   over its subtree); a switch or wire in a loop carries 0 (zero resistance: how a loop shares
   is not modelled). (Solved) a switch whose `closed` differs from what it `seen` says
   `switched {closed}` and clicks (`switch`, strength 0.8 closing at pitch 1, 0.6 opening at
   pitch 0.85), wherever it is wired or not; a switch not yet seen (new, copied, loaded) is
   taken as it is, silently. A wire that carried more than 0.02 A in the last step and has a
   plug that no longer joins a port sparks there (`power_spark`, strength with the current,
   full at 1 A).
6. **The motor pins** (below).

## One motor

`power.Motor` is the electrical side of a motor pin (`build.axle {motor: true}`). On such a pin
**`power.solve` is the only writer of the pin's drive** (its lock's joint): `build.motor`
takes `throttle` there and refuses `on`, `speed` and `max_torque`; `build.axle` refuses to take
the drive away; a self-powered pin (no `power.Motor`) is what it was. A pin's `build.Anchor.motor`
says only held (on, speed 0) or loose (off): it is written when that changes, never in every tick.

**The drive is a DC motor's.** Seen from the motor, the rest of its net is a Thevenin source:
V_o = j_o/g_o behind 1/g_o (its own terms taken out of the sums); through the throttle the
motor sees t·V_o behind t²/g_o. The current is I = (t·V_o − k·ω)/(R_m + t²/g_o) and the torque
k·I, so the pin's lock gets a velocity motor (rapier's force model, implicit in the step) of

```
target = t · V_o / k            (its no-load speed, clamped to ±100 rad/s)
gain   = k² / (R_m + t² / g_o)  (N·m·s: torque = gain × (target − ω))
```

which is exactly torque = k·I for the speed the step ends at: the torque falls linearly from
the stall torque k·t·V_o/(R_m + t²/g_o) to zero at the no-load speed, and the current rises as
the motor slows. It is rewritten only when the target moves by more than 0.01 rad/s or the gain
by more than 0.1 %, so a stalled motor's island can sleep. With several motors on one net each
sees the others' back-EMF of the tick before (below, "Known limits").

**Measured** (`an_electric_motor_runs_like_a_dc_motor`): k 1.5 V·s/rad, R_m 3374 Ω on a 9 V
battery of 1 Ω (3375 Ω in all): no load 6.0000 rad/s (V/k), on 4.5 V 3.000; braked with 1, 2
and 3 mN·m 4.5000, 3.0000 and 1.5000 rad/s (6 − 1500 τ) drawing 0.667, 1.333 and 2.000 mA
(τ/k); held still 2.667 mA (9/3375), 4 mN·m; the battery drains faster the harder it works.

**Idle.** With throttle 0, no part on the pin, or nothing else on its net that conducts, the
motor idles: `hold` (the default) holds its part where it is (a parked lock: a winch keeps its
load when its wire is pulled out), `free` lets it turn. A `hold` motor on a net with a battery
too weak to power it holds too. On a net with no battery but something that conducts (a lamp)
either motor is a generator: turned by hand it gives current and brakes as it does (the drive
towards 0 that its load makes): a `hold` motor holds only on a net with a source, so the
electric motor of the kind files (idle `hold`) lights a lamp when a hand turns it
(`a_held_motor_on_a_net_without_a_source_turns_as_a_generator`, and the generator flow of
`tests/devices.rs`).

**The throttle.** `build.motor {anchor, throttle}` (−1..=1; the part it drives stands for its
pin, and so does the motor's housing, `build.spawn`'s `entity`: the one body that hosts it), the
Motors panel and the inspector (`<`, `Off`, `>`, a slider), a hand's `use` at the pin (forward
→ reversed → off → forward: t > 0 to −t, t < 0 to 0, 0 to 1).

**It hums by data**: an `effect.Stream` of `motor_hum` on the pin, driven by `power.Motor`
`/speed` (`an_electric_motor_hums_by_its_speed`: scale 1/6, the level is 1 running, 0.5 at half
throttle, 0 held). The hum is the sound of turning: a motor powered but stalled (its part held
by a brake or a load it cannot lift) is silent, as a stalled DC motor on DC is; the Motors
panel and the inspector show it powered and drawing current (Known limits).

## The devices, as files

Five kinds in `packages/core/prefabs/kinds/`, all data, listed in the parts panel among the
parts (after the rope: by their `meta.kind.order`, 180 to 220, after the motor item's 160 and
before the torch's 230 in `build.catalog`; the hand tools come last in the panel), spawned whole by
`build.spawn {kind}`, the catalog and the panel. Each is a rootless machine kind (several
bodies, or sockets: machine.md, "Machine kinds"); no Rust names one. `build.spawn`'s reply
says which entity is which by the names below (`names`: `{"battery", "terminal"}`, a motor's
`pin` and `socket`, a button's `in`, `out`, `cap` and `slide`, a lamp's `base`).

| Kind | Order | What it is (its file) |
|---|---|---|
| `battery` | 180 | an aluminium body 20 x 32 x 7 mm, `power.Source` 9 V, 1 Ω, 1800 C (half an ampere-hour), its node itself; ONE socket `terminal` on its top (faces up, a brass stud), `power.Port` on the battery |
| `electric_motor` | 190 | a yellow POM housing 52 x 24 mm; its `pin` 14 mm right of the middle, one layer in front: a motor pin (`build.Anchor` with `motor`) with `power.Motor {k: 1.5, resistance: 66.5, rated: 9, node: housing}` and the `motor_hum` stream; ONE socket `socket` on its left end (faces left) |
| `button` | 210 | an iron housing 24 x 12 mm and a POM cap 14 x 6 on a sprung `slide` (prismatic, −4..0 mm, sprung to +2 mm, 1.5 N/m stiff): the slide carries `power.Switch {a: housing, b: cap}` and a `sense.Watch` (`position < −1.5 mm`, hold 2) that closes it and says `pressed` / `released`; TWO sockets, `in` on the left (node housing) and `out` on the right (node cap) |
| `lamp` | 220 | a glass bulb (a sphere drawn on an 18 x 30 mm body) with `power.Load {resistance: 90, rated: 9}` and the `lamp_glow` stream driven by its `/volts` (scale 1/9: full at 9 V, dimmer as they fall); ONE socket `base` at the left end of its brass base (21 x 12 mm under the bulb, 3 mm past the glass on the left: a plug docked there sits in it, as one sits in the battery's terminal) |
| `wire` | 200 | two plugs (`plug_a`, `plug_b`: brass, 6 x 3 mm) and a rope cable 150 mm long between them with `power.Wire {a, b}`, drawn by `cable_drawn` |

**Why these numbers.** The motor's 66.5 Ω make its stall torque on a full battery 0.2 N·m
(k·9/67.5), the motor item's; unloaded it runs at 6 rad/s (9/1.5). The lamp's 90 Ω draw 0.1 A
at 9 V (8.9 V across it behind the battery's 1 Ω). One socket a device: the battery's terminal
holds one plug, so one battery feeds one device; a button between battery and lamp has two.
With single-wire nets and one socket a battery, a battery, a motor and a lamp cannot share one
net: the "battery runs down" flow moves the battery's wire from the lamp to the motor.

**How a kind holds a tied set (the wire).** A wire is three entities tied, not bound (a rope
between two free plugs): no fastener, no pin. A kind file of several bodies used to have to be
one bound machine; the catalog now takes a rootless kind whose bodies are one *tied* set (ropes
and plugs standing at sockets join them: `catalog::load_machine`). Why not a root: a wire is
no machine (it is not welded, the hand carries one plug, the other follows), and a root would
make `machine.*` move both plugs as one. Why not two kinds and a `build.rope`: the cable's
length and `power.Wire` would be code's, and the parts panel could not make a whole wire.

**The lamp's look follows its power** through data: `lamp_glow` (effects.json) is a held glow
whose volume factor (the `effect.Stream` drive, `volts` scaled 1/9) also scales its opacity
(effect.md, "Streams"), so the bulb glows full at 9 V, dims as the battery runs down and glows
faintly when a hand turns a motor as a generator. Light cast on other things is not modelled.

**The player's flows** (`tests/devices.rs`, natively and in wasm, through the hand's input and
`ui.act`):

| Flow | What happens (measured) |
|---|---|
| a battery, a motor with a wheel and a wire from the parts panel, the plugs carried to the sockets | the wheel turns at 6.00 rad/s, 8.9+ V; the cable (slack, 150 mm) follows its plugs |
| a plug pulled out by the hand (over 4 N: in one tick) | the motor holds its wheel (no turn in 60 ticks), `running` false |
| battery → button → lamp, the cap pushed by the hand | closed in 5 ticks; the lamp at 8.90 V, glow 0.989; let up: dark |
| a marble from the panel dropped on the cap | pressed in 17 ticks, lit; lifted off: dark |
| a battery of 1.5 C on a lamp, then on the motor | glow 0.987 → 0.884 over 10 s, falling every second; the motor at EMF/k (5.34 rad/s on 8.01 V), slower when held (0.030 A) |
| the motor's wheel turned by the hand, a lamp wired, no battery | 2.83 rad/s, the lamp at 2.44 V (k·ω·90/156.5 within 5 %), glow 0.27; let go: it stops, 0 V |
| the Motors panel's `Off`, `<`, `>` on the wired motor | held (0), −6.00 and +6.00 rad/s |

**Looked at** (headless, the workshop scene at its own camera, 1280 x 720, the devices on
layer 2 in front of the kit). Alone: the battery a blue block with a silver terminal on top;
the electric motor a yellow box with its orange motor pin towards its right end and a brass
stub at its left end (the socket); the button a black housing with a red cap on top and a
brass stub at each side; the lamp a clear glass bulb on a brass base that reaches 3 mm past
the glass on the left, where its socket is; the wire a red cable lying on the bench between
two brass plugs. Wired: a socket with a plug in it is drawn green (the battery's terminal,
the motor's stub, the lamp's base), the cable a straight red line from plug to plug; the
plug in the lamp's base has its front half inside the green base, as the one in the
battery's terminal does (`tests/device_looks.rs` measures every socket's drawn box against
its plug's tip). A battery wired to a lamp by `power.wire {kind: "wire"}`: the red cable from the
terminal down to the lamp's green base, the bulb a white core in a warm halo. A battery
wired to the motor on two blocks: its wheel (a plain black disc, so its turn does not show)
and, in its place, a crank, which stands up-left in one frame and down-left a sixth of a
second later. Battery, button and lamp: off, the cap up and
the bulb clear; a marble lying on the cap, the cap down in the housing and the bulb a
cream-white core in a warm halo about twice its size. The cart: the yellow motor at its
front with its wheel, the battery standing on the steel rod, the free wheel at the back, the
wire from the terminal down to the motor; three quarters of a second later it is 90 mm
further left, the wire with it.

## Switches, buttons, fuses

- **A rocker**: a part with `power.Switch` and no watch. A hand's `use` within 12 mm on its
  layer flips it (switches before motor pins: the nearest switch no watch sets); `power.set
  {switch, closed}` writes it. The tick says `switched` and clicks.
- **A button**: a cap on a sprung slide, the slide joint carrying `power.Switch` and a
  `sense.Watch {source: {joint: "position"}, op: "<", value, signal: ["pressed", "released"],
  sets: {component: "power.Switch", pointer: "/closed"}}`. Pushed, it says `pressed` whether or
  not anything is wired to it, and closes its circuit; let go, `released`. A hand's `use` leaves
  a watched switch alone (a cap has to be pushed). A switch on a joint clicks where the joint
  holds its first body.
- **A fuse**: a switch whose watch reads its own current, `{source: {component:
  "power.Switch", pointer: "/current"}, op: "<=", value: I_max, on: true, hold: 2, sets: {…
  "/closed"}}`: over I_max for 2 ticks it opens (`blown`), the current goes to 0 and 2 ticks
  later it closes again: a self-resetting fuse that pulses while the fault lasts (a latching
  one is left for later). The watch runs before the solve, so it reads the current of the
  tick before: one lamp's 0.1 A holds a fuse of 0.15 A, a second lamp (0.198 A) blows it in
  2 ticks.

## API

| Method | Flags | What |
|---|---|---|
| `power.info {entity}` | | a battery, lamp, motor pin, switch, port, wire or wire plug: its power components, whether a watch sets its switch, its wire, the ports of its plugs, and its net solved now (`net`: volts, live, current drawn, nodes, sources, loads, motors, wires, closed switches) |
| `power.nets {limit?}` | | every net solved now, by name (its lowest vertex), 1..=2048 (256), and the counts of each component |
| `power.set {switch, closed}` | mutates | a switch closed or opened; the next tick solves and says `switched`; `was`, whether a watch sets it (it will write it again when it next flips), a note |
| `power.wire {a, b, plugs? \| kind?, slack?}` | mutates | a wire between two free sockets that are on and have ports. `plugs`: two loose plugs of their tag (a rope is made between them) or the two plugs of a wire plugged in nowhere (its own cable, which must reach); `kind`: a plug kind (two are spawned, a rope made) or a whole-wire kind (two plug bodies and a cable with `power.Wire`, as the core package's `wire`: one is spawned, its cable kept). The plugs are put at the seats at rest and asked in: they dock in the next tick. A rope made here is taut + `slack` (0..=1 m, default 0.01; at most 1 m); `slack` with a cable of its own is refused. Sockets farther apart than a whole wire's cable are refused with `data.length` and `data.apart` (m) and the way that works with the shipped content: `build.delete` a wire's rope (`names.cable`) and give its two plugs as `plugs` (a rope up to 1 m is made) |

Refusals name what to do: no port on a socket (`entity.set power.Port {node}`), a taken or off
socket, a plug docked, held by a hand, fastened, of another tag or the end of a wire whose
other plug was not given, a wire longer than 1 m or a cable too short for the seats, a full
workshop (a wire takes 3 connectors, 2 with its own cable given, and, spawned, 2 parts), a kind
that makes no plug of the sockets' tag (the hint lists the kinds of the catalog that do), and a
seat another body covers: a body of the socket's layer (or of every layer, the bench) reaching
more than 0.5 mm (`SEAT_DEPTH`) into the plug put there, other than the socket's host, the
plugs given and ropes, is named in `data.blocked_by` (with `socket`): that plug would be pushed
out in the first tick and never dock (a battery's terminal under the motor it was to drive:
`power_wire_refuses_a_seat_another_body_covers_and_says_which`). Nothing changes the world
before every check has passed. The
inspector shows `power.info` as it is for a selected battery (volts, current, a charge bar), lamp
(a brightness bar: volts over rated), motor pin (volts, current, speed, throttle), switch, wire
or plug, and each one's net (editor.md, "Read-outs"). `build.motor`
on a powered pin with `on`/`speed`/`max_torque`, a throttle on a self-powered pin and a
`build.axle` that would take a powered pin's drive are refused with the way to do it.

## Signals

| Signal | To | Data |
|---|---|---|
| `power_on` / `power_off` | a load, a motor pin | `{volts}`: its net's volts when it flipped |
| `switched` | a switch | `{closed}` |
| `pressed` / `released`, `blown` / `mended`, … | a switch's watch entity | the watch's own signals ([sense.md](sense.md)) |

The machine relay brings them to the scripts of the device's machine.

## Machines

`machine.copy` copies a battery, lamp or motor with nothing flowing (`volts`, `current`,
`speed` 0, `on` false; the same charge), a switch not yet seen (its click is not replayed), a
wire's current 0 (`power::reset_copied`); nodes inside the copy are remapped with it.
`machine.save` writes the same (`power::free_json`). The saved kind spawns a device that works
once wired (`machines_with_power_copy_and_save`).

A machine's **riders** (machine.md, "Riders") are the plugs of a wire with both plugs in its
sockets: the cart of `tests/devices.rs` (a chassis with a battery and an electric motor welded
on, wired) is one machine of 5 bodies plus a wire (`machine.info` lists its two plugs under
`riders`). `machine.copy` copies the wire with it (the copy's plugs dock in the copy's sockets
in the next tick and it runs on its own battery); `machine.save` writes it, and the kind spawns
wired, powered and running. A wire with one plug elsewhere stays.

## Hostile input

Components out of range are refused (above). What passes but makes no sense: a `power.Motor`
on what is no pin, a `power.Port` on what is no socket, are removed by the next solve with a
warning. A switch or device whose node is gone is a node like any other (an entity is a name);
a wire whose plug is gone joins nothing at that end; a plug whose pair is inconsistent joins
nothing. Nothing panics; every number written is finite (an infinite or NaN sum leaves the net
skipped).

## State and determinism

Everything a circuit is lives in the six components (and the docks, the motor pins' joints):
in every snapshot, the same natively and in wasm, with frames or without, after a restore at
any tick and through `project.save` / `project.open` (`tests/power_state.rs`: a session that
wires, switches, pulls out, plugs again, throttles, presses and deletes gives the same hashes
and signals after a restore at every tick, and `power.nets` the same right after it). Order is
entity order everywhere; sums run in that order in f64.

What the two passes keep between ticks (runtime, never state): the nets, with the versions of
the ten columns they were derived from (`power.*`, `dock.Plug`, `dock.Socket`, `build.Anchor`,
`physics.Joint`; a pass's own writes join or part no net, so they are kept across them), and
for each pass the versions as it left them and whether it was **quiet**. `power.solve` is quiet
when no flip is pending, no motor turned and no plug sparked; `power.book` when nothing flowed
and no motor turned. A pass does nothing while the versions are those it left, it was quiet and
no motor's part turns now: then running would write nothing (the speeds are the one thing
it reads outside the columns), so a world restored at any tick runs the same. A battery that
drains writes its charge every tick, so both run while current flows. A restore touches every
version: the first tick after it derives the nets again.

## Cost

By the per-system clock, the test profile (gravivarg at opt-level 0), lowest of three runs of
60 frames (`what_power_costs_a_tick`), the two passes together, native (December 2026) / wasm
under node (the last measurement):

| World | `power.solve` + `power.book` |
|---|---|
| no power component (100 blocks) | 0.0015 / 0.0024 ms |
| 100 nets of a battery wired to a hub, a switch to a lamp, open (at rest) | 0.010 / 0.010 ms |
| the same, closed (lit: solved twice every tick, the nets kept) | 0.32 / 0.41 ms |
| one net of 1000 devices (a battery, 999 lamps, 999 closed switches in a chain) | 1.05 / 1.21 ms |
| the same, its last switch flipped every tick (the big net derived anew) | 1.80 / 1.89 ms |
| 100 lit nets, every switch flipped every tick (the nets derived anew, signals, clicks) | 0.83 / 1.02 ms |

The lit rows pay for two solves a tick: `power.book` solves the nets a second time, after the
step, so that energy is never created (one pass alone cost about half: 0.22 / 0.27 ms for 100
lit nets).
At rest each pass reads the columns' versions and stops there (0.006 ms each with 100 nets;
`tests/circuit_cost.rs` measures them at rest while a machine runs elsewhere).

At rest nothing is written (`power_at_rest_writes_nothing`: open switches, motors held at
throttle 0, motors on dead nets, a free motor stopped: 600 ticks write none of the power, dock,
pin or joint columns, and nothing is said). The bounds the tests assert are about ten times
these (`tests/powers/mod.rs`).

## Tests

- `tests/power.rs` (hand-worked numbers beside each assertion): a battery lights a lamp and
  drains (8.9 V, 0.1 A, 0.1 C a second; power_on on the 3rd tick; pulled out: dark, a spark,
  power_off); two batteries in parallel share a lamp (8.93309 V, 2 : 1) and a full one charges
  an empty one (4.5 A, then the EMFs close in tick by tick); the DC motor line; a winch lifts at
  its speed; a generator turned at 10 rad/s charges a half-full battery through a wire
  (0.675 A) and a coasting one spins down through a lamp (e^(−t k²/(I·1400))); a switch;
  buttons wired and not; a fuse; a wire pulled out stops a winch that holds its load; the
  throttle by `build.motor` and the hand; the hum; hostile data refused or repaired; every
  method given any entity never panics.
- `tests/power_state.rs`: principle 5 for `power.set`, `power.wire` (both forms), `build.motor
  {throttle}` and `dock.unplug`; the session restored at every tick and through a project, with
  frames and without; machines copied and saved; at rest writes nothing; cost.
- `tests/modes.rs`: the Motors panel and the inspector drive an electric motor by its throttle.
- `tests/devices.rs`: the five kinds of the catalog; the player's flows above; the cart (one
  machine plus a wire, copied with its wire, saved and spawned running, moved with its wire);
  the devices' session the same with frames and without, after a restore at every tick and
  through a project.
- `tests/api_results.rs`: every `power.*` reply fits its declared result.
- `tests/power_wire.rs` (`power.wire` with the shipped `wire`, as a
  kind and as a free wire's plugs; its refusals; principle 5 for both); `tests/power_numbers.rs`
  (nets as Millman says, extreme nets, energy not created by a generator spun and let go or a
  motor flicked past its speed); `tests/power_hostile.rs` (counts at their largest, huge
  numbers, hostile docks, watches, kind files and references); `tests/circuit_state.rs`
  (every dock, watch and power method between ticks in the snapshot; at rest nothing written,
  a steady current only what it changes); `tests/circuit_cost.rs` (the systems at rest while a
  machine runs elsewhere, while currents change, in the rover and rope scenes; worlds without
  docks, watches or power hash the same with those plugins and without); `tests/power_golden.rs`
  (a workshop session's golden hashes, with frames and without, natively and in wasm, after a
  restore at every tick and through a project); `tests/device_looks.rs` (a docked plug touches
  what is drawn of its socket); `tests/machine_riders.rs` (machine.md).

## Known limits

- **One bus a net**: no series circuits (two batteries for twice the volts), no resistance of
  wires or switches, no short circuits (a net of zero resistance draws what its sources' own
  resistance lets it), no inductance or capacitance. Current in a loop of wires or switches is
  not apportioned (0).
- **Several motors on one net** see each other's back-EMF one tick late (each motor's own is
  in its implicit drive). Exact for one motor a net; two motors and nothing else couple a tick
  late, which can make them ring a little when one is jerked.
- **What a rotor gives up within one step beyond its end speed is lost**, never created: a
  generator's drive is implicit, so a light rotor flicked fast stops in a step and its lamp
  gets what the end speed makes (about nothing), not the flick's energy. Booking the energy
  the step took from the rotor would need the impulse the drive gave (rapier's, not read).
- **The workshop's drum winds without being pulled back by its rope** (workshop.md, "A drum
  winds"): a winch runs at its no-load speed whatever it lifts and draws what it draws unloaded
  (an electric winch lifting a load draws no more than one lifting nothing); a load on a motor
  is a torque on its part (a brake, gears, a lever). Open: the rope's tension as a torque T·r
  on the drum, which changes the winch of a self-powered motor too (its goldens).
- A motor's `speed` is its part's against the pin's host as the step ended (booked); the
  drive of the next step is decided with it.
- A switch's watch reads the current of the tick before; a fuse is self-resetting.
- **A wire's cable is a rope**: it limits how far its plugs part and is drawn as a straight
  line between them, slack or taut; it does not sag or lie on things.
- **A stalled motor is silent**: the hum follows the speed (a stream has one drive), so a motor
  powered but held still says nothing; the Motors panel and the inspector show it drawing
  current. A drive of two inputs (speed for the pitch, current for the volume) would change the
  `effect.Stream` schema and the hash of every world with a driven stream.
- **A free-running motor draws almost nothing**: the current is (t·V_o − k·ω)/R, and an
  unloaded motor runs at its no-load speed, so a read-out shows current only under a load.
- **One socket a battery**: a battery feeds one device; a battery, a motor and a lamp cannot
  share a net ("Why these numbers"). A hub kind with several sockets on one node would.
