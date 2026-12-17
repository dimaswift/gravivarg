#!/usr/bin/env python3
"""The five use cases of ADR 0009 (§8) built in the workshop by an agent through the real gv-mcp,
with fixed steps: the session an agent went through cold (stage 8), made repeatable. Run by
`cargo xtask test mcp`, or by hand from the repo root:

  python3 tools/agent/workshop_e2e.py --gv-mcp target/debug/gv-mcp \
      --engine-bin target/debug/gravivarg \
      [--node-js target/wasm32-unknown-emscripten/web-dev/gravivarg.js] [--no-node] \
      [--no-headless] [--shots DIR] [--keep]

Every use case is one code-mode program (`run`, docs/systems/agent.md) that starts from the
workshop as it boots (`snapshot.load {slot: "start"}`) and builds through the same methods a
player's tools use:
  UC1 a battery wired to an electric motor that turns a crank: 6 rad/s at 9 V, slower when a
      hand holds the crank back, the battery draining; run down to a tenth, slower again;
  UC2 a button that switches a lamp, pressed by a solid hand, then by a marble dropped on it;
  UC3 two steel rods welded with the torch (a hand takes it from the shelf, loads a weld rod,
      holds F at the seam), then the weld loaded by the hand until it sags and snaps;
  UC4 two rods on adjacent layers screwed with the screwdriver, then a bolt and a nut, and the
      screw taken out again (back into the screwdriver);
  UC5 one machine of these: a motor on a welded stand powered through a button, named, copied,
      saved as a kind (`machine.save`), spawned again from the catalog; all three run.
The program returns the numbers; this script checks them. The same programs run on nogpu
(native), on the wasm build under node and on headless (native, rendering): the state hash after
each use case must be the same on all three. On headless one picture per use case is taken
(MCP `screenshot`) and must not be blank (`--shots DIR` keeps them).

Each engine reads its own copy of packages/ in a temp folder outside gv-mcp's root, the engine's
working directory (`--packages=<absolute path>`, as agent.md tells an agent: under node the
engine mounts that folder), so the kind UC5 saves goes there, on every engine, and never into the
repo, and every engine boots the same catalog. Nothing here
depends on wall-clock time: programs advance by ticks only (the timeouts are generous bounds).
Python stdlib only.
"""
import argparse
import json
import os
import shutil
import sys
import tempfile
import time

sys.dont_write_bytecode = True  # keep tools/agent clean
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from gvmcp import GvMcp  # noqa: E402
from engine_e2e import colours, png_decode  # noqa: E402

PASSED, SKIPPED = [], []
RUN_TIMEOUT_S = 1800  # a bound, not a measure: the slowest engine (wasm under node) needs ~a minute


def step(name):
    def deco(fn):
        t0 = time.monotonic()
        r = fn()
        dt = time.monotonic() - t0
        PASSED.append((name, dt))
        print(f"  ok  {name} ({dt:.2f} s)", flush=True)
        return r
    return deco


# ----------------------------------------------------------------------------- the programs

# Helpers every use case uses (globals persist between runs), and the workshop as it boots.
PRELUDE = r"""
P = 1
function H() return hand.state{player = P}.hands[1] end
-- Move hand P's cursor and let n ticks run (a hand's input takes effect at the next tick).
function go(to, n) hand.move{player = P, to = to}; gv.step(n or 1) end
function to_layer(layer)
  for _ = 1, 8 do
    local h = H()
    if h == nil or h.layer == layer then break end
    hand.hop{player = P, delta = layer > h.layer and 1 or -1}; gv.step(1)
  end
end
function let_go() hand.grab{player = P, on = false}; hand.materialize{player = P, on = false}; gv.step(1) end
function pos(e) return gv.get(e, "core.Transform2D").pos end
-- Mean angular speed of e over n ticks, rad/s.
function spin(e, n) local s = 0 for _ = 1, n do gv.step(1); s = s + physics.body{entity = e}.angvel end return s / n end
-- F held with the tool in hand until its work ends: the ticks it took (nil: it never ended).
function press(it, n)
  hand.work{player = P, on = true}; gv.step(1)
  local met, k = gv.step_until(function() return not tool.info{tool = it}.working end, n)
  hand.work{player = P, on = false}; gv.step(1)
  return met and k + 1 or nil
end
function kinds(list) local t = {} for _, c in ipairs(list) do table.insert(t, c.kind) end table.sort(t) return t end
snapshot.save{slot = "start"}
return {tick = gv.tick(), workshop = build.workshop{}, parts = #build.state{}.parts}
"""

UC1 = r"""
snapshot.load{slot = "start"}
-- The motor pinned to the board by two axles through its housing, the crank on its pin.
local X, Y = -0.10, 0.075
local m = build.spawn{kind = "electric_motor", pos = {X, Y}, layer = 1}
build.axle{at = {X - 0.018, Y}, part = m.entity}
build.axle{at = {X - 0.004, Y}, part = m.entity}
local pin = m.names.pin
local crank = build.spawn{kind = "crank", pos = pos(pin), layer = 2, rot = math.pi / 2}.entity
local axle = build.axle{at = pos(pin), part = crank}
local bat = build.spawn{kind = "battery", pos = {-0.17, 0.016}, layer = 1}
local wire = power.wire{a = bat.names.terminal, b = m.names.socket, kind = "wire"}
gv.step(120)
local free = spin(crank, 60)
local free_volts = build.motor{anchor = pin}.power.volts
-- A load: the hand holds the crank's arm while the motor pulls.
build.motor{anchor = pin, throttle = 0}; gv.step(5)
local t = gv.get(crank, "core.Transform2D")
local arm = {t.pos[1] + 0.03 * math.cos(t.rot), t.pos[2] + 0.03 * math.sin(t.rot)}
go({arm[1], arm[2] + 0.03}); to_layer(2)
hand.materialize{player = P}; gv.step(2)
go({arm[1], arm[2] + 0.004}, 30)
hand.grab{player = P}; gv.step(1)
local held = H().grip ~= nil and H().grip.target == crank
local q0 = gv.get(bat.entity, "power.Source").charge
build.motor{anchor = pin, throttle = 1}
gv.step(60)
local loaded = spin(crank, 60)
local amps = build.motor{anchor = pin}.power.current
local q1 = gv.get(bat.entity, "power.Source").charge
let_go(); go({0.0, 0.2}, 120)
-- Run down to a tenth of its charge (hours at these currents): its EMF falls to 85 %.
entity.patch{entity = bat.entity, component = "power.Source", pointer = "/charge", value = 180}
gv.step(60)
local low = spin(crank, 60)
local s = gv.get(bat.entity, "power.Source")
return {axle = axle.made, wire = wire.spawned, free = free, free_volts = free_volts, held = held,
        loaded = loaded, amps = amps, drained = q0 - q1, low = low, low_volts = s.volts}
"""

UC2 = r"""
snapshot.load{slot = "start"}
local L = 1
local bat = build.spawn{kind = "battery", pos = {-0.01, 0.016}, layer = L}
local btn = build.spawn{kind = "button", pos = {0.045, 0.006}, layer = L}
local lamp = build.spawn{kind = "lamp", pos = {0.105, 0.015}, layer = L}
power.wire{a = bat.names.terminal, b = btn.names["in"], kind = "wire"}
power.wire{a = btn.names.out, b = lamp.names.base, kind = "wire"}
gv.step(30)
local function light() return power.info{entity = lamp.entity}.load end
local function closed() return gv.get(btn.names.slide, "power.Switch").closed end
local dark = light()
-- A solid hand pushes the cap down, then lifts.
go({0.045, 0.045}); to_layer(L)
hand.materialize{player = P}; gv.step(2)
hand.move{player = P, to = {0.045, 0.012}}
local pressed, n1 = gv.step_until(closed, 120)
gv.step(10)
local lit = light()
hand.move{player = P, to = {0.045, 0.06}}
local released, n2 = gv.step_until(function() return not closed() end, 120)
gv.step(10)
local off = light()
hand.materialize{player = P, on = false}
go({0.0, 0.2}, 5)
-- A marble dropped on the cap holds it down.
build.spawn{kind = "marble", pos = {0.045, 0.045}, layer = L}
local by_marble, n3 = gv.step_until(closed, 240)
gv.step(60)
return {dark = dark, pressed = pressed, n1 = n1, lit = lit, released = released, n2 = n2, off = off,
        by_marble = by_marble, n3 = n3, lit2 = light()}
"""

UC3 = r"""
snapshot.load{slot = "start"}
-- Rod A held by two axles, rod B by one; their ends meet at x = 30.7 mm.
local Y = 0.16
local A = build.spawn{kind = "rod_11", pos = {-0.025, Y}, layer = 1}.entity
local B = build.spawn{kind = "rod_11", pos = {0.0865, Y}, layer = 1}.entity
build.axle{at = {-0.065, Y}, part = A}
build.axle{at = {-0.035, Y}, part = A}
local pinB = build.axle{at = {0.0865, Y}, part = B}.pin
-- The hand takes the torch from the shelf by its grip, turns it tip down.
local torch = gv.find("torch")[1]
local t = pos(torch)
local gx = t[1] - 0.012
go({gx, 0.14}); to_layer(0)
hand.materialize{player = P}; gv.step(2)
go({gx, t[2] + 0.0115}, 30)
hand.grab{player = P}; gv.step(2)
local grabbed = H().grip ~= nil and H().grip.target == torch
go({gx, 0.17}, 30)
hand.turn{player = P, steps = -6}; gv.step(30)
-- F at the top weld rod on the shelf loads it (the torch's jaw over it).
local wr = pos(gv.find("weld_rod_c")[1])
go({wr[1], 0.17}, 40)
go({wr[1], wr[2] + 0.0415}, 40)
hand.work{player = P, on = true}; gv.step(2); hand.work{player = P, on = false}; gv.step(1)
local loaded = tool.info{tool = torch}.loaded.weld_rod
-- Up, one layer back (the rods' layer), the tip (67 mm below the hand) at the seam; F held.
go({wr[1], 0.2}, 30)
to_layer(1)
go({0.0307, Y + 0.067}, 60)
local weld_ticks = press(torch, 60)
local weld
for _, c in ipairs(joint.list{entity = B}.connectors) do if c.kind == "weld" then weld = c.connector end end
-- The torch put down away from the work; B's pin taken out: B hangs on the weld.
go({0.21, 0.2}, 40)
let_go(); gv.step(90)
build.delete{entity = pinB}
gv.step(30)
local hanging = joint.info{joint = weld}.stress
-- The hand pushes B down 60 mm from the weld, 0.2 mm every 3 ticks, until the weld snaps.
local x = 0.09
go({x, 0.185}, 2)
hand.materialize{player = P}; gv.step(2)
local y = Y + 0.0055 + 0.0062
go({x, y}, 30)
local sagged_at, broke_at, bent, torque = nil, nil, 0, 0
for _ = 1, 600 do
  y = y - 0.0002
  go({x, y}, 3)
  local ok, info = pcall(joint.info, {joint = weld})
  if not ok then broke_at = gv.tick(); break end
  local s = info.stress
  if s.bent ~= 0 and not sagged_at then sagged_at = gv.tick() end
  bent = math.max(bent, math.abs(s.bent))
  torque = math.max(torque, s.load.torque)
end
hand.materialize{player = P, on = false}
gv.step(30)
local snap
for _, b in ipairs(effect.recent{limit = 40}.bursts) do if b.effect == "break_weld" then snap = b.entity end end
return {grabbed = grabbed, loaded = loaded, weld = weld, weld_ticks = weld_ticks, hanging = hanging,
        sagged_at = sagged_at, broke_at = broke_at, bent = bent, torque = torque, snap = snap,
        yield = hanging.yield_torque, max_bend = hanging.max_bend}
"""

UC4 = r"""
snapshot.load{slot = "start"}
local r1 = build.spawn{kind = "rod_7", pos = {0.0, 0.006}, layer = 1}.entity
local r2 = build.spawn{kind = "rod_7", pos = {0.03, 0.006}, layer = 2}.entity
-- The hand takes the screwdriver from the shelf, turns it tip down (tip 40 mm below the hand).
local sd = gv.find("screwdriver")[1]
local t = pos(sd)
local gx = t[1] - 0.01
go({gx, 0.14}); to_layer(0)
hand.materialize{player = P}; gv.step(2)
go({gx, t[2] + 0.012}, 30)
hand.grab{player = P}; gv.step(2)
local grabbed = H().grip ~= nil and H().grip.target == sd
go({gx, 0.17}, 30)
hand.turn{player = P, steps = -6}; gv.step(30)
-- F at a part on the shelf loads it (lifted first: hopping low would sweep the kit).
local function take(name)
  local p = pos(gv.find(name)[1])
  go({H().pos[1], 0.17}, 40); to_layer(0)
  go({p[1], 0.17}, 40); go({p[1], p[2] + 0.040}, 40)
  press(sd, 5)
  go({p[1], 0.17}, 30)
end
-- The tip over (x, y) from layer `layer` (the two parts on the two layers behind it).
local function over(x, y, layer) go({x, 0.17}, 40); to_layer(layer); go({x, y + 0.040}, 40) end
take("screw_c")
over(0.0, 0.006, 3)
local screwed = press(sd, 60)
local after_screw = kinds(joint.list{entity = r2}.connectors)
take("bolt_b"); take("nut_a")
local loaded = tool.info{tool = sd}.loaded
over(0.03, 0.006, 3)
local bolted = press(sd, 60)
local both = kinds(joint.list{entity = r2}.connectors)
over(0.0, 0.006, 3)
local out = press(sd, 60)
local left = kinds(joint.list{entity = r2}.connectors)
local back = tool.info{tool = sd}.loaded
go({0.0, 0.08}, 40)
return {grabbed = grabbed, screwed = screwed, after_screw = after_screw, loaded = loaded, bolted = bolted,
        both = both, out = out, left = left, back = back, r1 = r1}
"""

UC5 = r"""
snapshot.load{slot = "start"}
local X0, L = -0.12, 1
-- The stand: two base rods end to end on the bench, welded with the torch where they meet; a
-- post welded upright on the first.
local base1 = build.spawn{kind = "rod_11", pos = {X0, 0.006}, layer = L}.entity
local base2 = build.spawn{kind = "rod_5", pos = {X0 + 0.0812, 0.006}, layer = L}.entity
local post = build.spawn{kind = "rod_7", pos = {X0, 0.0472}, layer = L, rot = math.pi / 2}.entity
build.fix{at = {X0, 0.0116}, part = post}
local bat = build.spawn{kind = "battery", pos = {X0 - 0.035, 0.0277}, layer = L}
local mot = build.spawn{kind = "electric_motor", pos = {X0, 0.0950}, layer = L}
local btn = build.spawn{kind = "button", pos = {X0 + 0.03, 0.0177}, layer = L}
local torch = build.spawn{kind = "torch", pos = {X0 + 0.0556, 0.061}, layer = L, rot = -math.pi / 2}.entity
tool.load{tool = torch, kind = "weld_rod", count = 1}
local use = tool.use{tool = torch}
gv.step(use.ticks + 1)
local weld = kinds(joint.list{entity = base2}.connectors)
build.delete{entity = torch}
-- The devices welded on, the crank on the motor's pin, two wires through the button.
local fixes = {
  build.fix{at = {X0 - 0.035, 0.0115}, part = bat.entity}.made,
  build.fix{at = {X0, 0.0825}, part = mot.entity}.made,
  build.fix{at = {X0 + 0.03, 0.0115}, part = btn.entity}.made,
}
local pin = mot.names.pin
local crank = build.spawn{kind = "crank", pos = pos(pin), layer = L + 1, rot = math.pi / 2}.entity
build.axle{at = pos(pin), part = crank}
power.wire{a = bat.names.terminal, b = btn.names["in"], kind = "wire"}
power.wire{a = btn.names.out, b = mot.names.socket, kind = "wire"}
gv.step(30)
local built = {bodies = #machine.info{entity = base1}.bodies, docked = dock.list{}.docked, overlaps = physics.overlaps{}.count}
local named = machine.name{entity = base1, name = "crank_stand", kind = "crank_stand"}
-- A marble on the cap: the motor runs.
local function run_with_marble(cap, slide, layer, cranks)
  local c = pos(cap)
  build.spawn{kind = "marble", pos = {c[1], c[2] + 0.025}, layer = layer}
  local met = gv.step_until(function() return gv.get(slide, "power.Switch").closed end, 240)
  gv.step(60)
  local w = {}
  for _, k in ipairs(cranks) do w[#w + 1] = 0 end
  for _ = 1, 60 do
    gv.step(1)
    for i, k in ipairs(cranks) do w[i] = w[i] + physics.body{entity = k}.angvel / 60 end
  end
  return met, w
end
local pressed, w1 = run_with_marble(btn.names.cap, btn.names.slide, L, {crank})
-- A copy 170 mm right: its own root, every body, the wire riding along.
local cp = machine.copy{entity = base1, by = {0.17, 0.0}}
local function copy_of(e) for _, p in ipairs(cp.map) do if p[1] == e then return p[2] end end end
gv.step(30)
local copy = {bodies = #cp.bodies, root = cp.root ~= nil and cp.root ~= named.root, left = #cp.left, dropped = #cp.dropped}
local pressed2, w2 = run_with_marble(copy_of(btn.names.cap), copy_of(btn.names.slide), L, {crank, copy_of(crank)})
-- Saved as a kind of the catalog, spawned again on layer 3: wired as saved.
local saved = machine.save{entity = base1, name = "agent_crank_stand",
                           doc = "A crank on an electric motor on a welded steel stand, powered through a button"}
local listed = false
for _, k in ipairs(build.catalog{}.kinds) do if k.kind == "agent_crank_stand" then listed = true end end
local sp = build.spawn{kind = "agent_crank_stand", pos = {0.0, 0.006}, layer = 3}
gv.step(30)
local docked = dock.list{}.docked
local pressed3, w3 = run_with_marble(sp.names.cap, sp.names.slide, 3, {crank, copy_of(crank), sp.names.crank})
return {weld = weld, fixes = fixes, built = built, rooted = named.rooted, pressed = pressed, w1 = w1,
        copy = copy, pressed2 = pressed2, w2 = w2, saved = {bodies = saved.bodies, written = saved.written},
        listed = listed, spawned_root = sp.root ~= nil, docked = docked, pressed3 = pressed3, w3 = w3}
"""

CASES = [("uc1_motor_crank", UC1), ("uc2_button_lamp", UC2), ("uc3_weld_snap", UC3),
         ("uc4_screw_bolt", UC4), ("uc5_machine", UC5)]


# ----------------------------------------------------------------------------- the checks

def near(what, got, want, tol):
    assert got is not None and abs(got - want) <= tol, f"{what}: {got} (want {want} +- {tol})"


def check_uc1(r):
    assert r["axle"] == "motor" and r["wire"] is True and r["held"] is True, r
    # Unloaded: the motor's speed is its volts over its constant (k = 1.5 V s/rad): 6 rad/s at 9 V.
    near("UC1 volts", r["free_volts"], 9.0, 0.05)
    near("UC1 free speed", r["free"], r["free_volts"] / 1.5, 0.1)
    assert r["loaded"] < 0.75 * r["free"] and r["amps"] > 0.02, f"UC1 the hand's load slows it: {r}"
    assert r["drained"] > 0.05, f"UC1 the battery drains under the load: {r}"
    near("UC1 volts at a tenth", r["low_volts"], 0.85 * 9.0, 0.1)
    near("UC1 speed at a tenth", r["low"], r["low_volts"] / 1.5, 0.1)


def check_uc2(r):
    assert r["dark"]["on"] is False, r
    assert r["pressed"] and r["n1"] <= 30 and r["lit"]["on"] and r["lit"]["volts"] > 8.8, f"UC2 the hand lights it: {r}"
    assert r["released"] and r["off"]["on"] is False, f"UC2 lifted, dark: {r}"
    assert r["by_marble"] and r["lit2"]["on"] and r["lit2"]["volts"] > 8.8, f"UC2 the marble lights it: {r}"


def check_uc3(r):
    assert r["grabbed"] and r["loaded"] == 1, f"UC3 torch taken and loaded: {r}"
    assert r["weld"] and r["weld_ticks"] is not None and r["weld_ticks"] <= 45, f"UC3 welded: {r}"
    assert r["hanging"]["bent"] == 0 and r["hanging"]["strain"] < 0.1, f"UC3 B hangs on the weld: {r['hanging']}"
    assert r["sagged_at"] and r["broke_at"] and r["sagged_at"] < r["broke_at"], f"UC3 sags, then snaps: {r}"
    assert r["torque"] >= 0.95 * r["yield"], f"UC3 sagged at its yield torque: {r}"
    assert r["bent"] >= 0.8 * r["max_bend"], f"UC3 snapped once bent to its max: {r}"
    assert r["snap"] == r["weld"], f"UC3 the break effect at the weld: {r}"


def check_uc4(r):
    assert r["grabbed"], r
    assert r["screwed"] == 30 and r["after_screw"] == ["screw"], f"UC4 screwed in 30 ticks: {r}"
    assert r["loaded"] == {"bolt": 1, "nut": 1}, f"UC4 bolt and nut loaded: {r}"
    assert r["bolted"] == 40 and r["both"] == ["bolt", "screw"], f"UC4 bolted in 40 ticks: {r}"
    assert r["out"] == 20 and r["left"] == ["bolt"] and r["back"] == {"screw": 1}, f"UC4 screw out, back in the tool: {r}"


def check_uc5(r):
    assert r["weld"] == ["weld"] and r["fixes"] == ["weld", "weld", "weld"], f"UC5 the stand welded: {r}"
    assert r["built"] == {"bodies": 8, "docked": 4, "overlaps": 0}, f"UC5 built: {r['built']}"
    assert r["rooted"] and r["pressed"], r
    near("UC5 motor", r["w1"][0], 6.0, 0.1)
    assert r["copy"] == {"bodies": 8, "root": True, "left": 0, "dropped": 0}, f"UC5 copy: {r['copy']}"
    assert r["pressed2"], r
    for w in r["w2"]:
        near("UC5 motor and copy", w, 6.0, 0.1)
    assert r["saved"] == {"bodies": 8, "written": True} and r["listed"], f"UC5 saved and listed: {r}"
    assert r["spawned_root"] and r["docked"] == 12 and r["pressed3"], f"UC5 spawned wired: {r}"
    for w in r["w3"]:
        near("UC5 all three", w, 6.0, 0.1)


CHECKS = {"uc1_motor_crank": check_uc1, "uc2_button_lamp": check_uc2, "uc3_weld_snap": check_uc3,
          "uc4_screw_bolt": check_uc4, "uc5_machine": check_uc5}


# ----------------------------------------------------------------------------- the session

def launch(m, a, mode):
    args = {"mode": mode, "timeout_s": a.launch_timeout, "args": [f"--packages={os.path.join(a.copies, f'pk_{mode}')}"]}
    if mode in ("nogpu", "headless"):
        args["bin"] = os.path.abspath(a.engine_bin)
    if mode == "node" and a.node_js:
        args["bin"] = os.path.abspath(a.node_js)
    r = m.call("engine_launch", timeout=a.launch_timeout + 30, **args)
    assert r.get("ready", True) is not False, f"{mode} engine not ready: {r}"
    return r["engine"]["id"]


def run(m, eid, code):
    r = m.call("run", engine=eid, code=code, hash=True, timeout_s=RUN_TIMEOUT_S, timeout=RUN_TIMEOUT_S + 60)
    assert "error" not in r, json.dumps(r.get("error"))[:2000]
    return r


def use_cases(m, a, mode, shots):
    """The prelude and the five programs on a new engine of `mode`: {case: hash}, results."""
    eid = launch(m, a, mode)
    hashes, results, pictures = {}, {}, None
    try:
        r = run(m, eid, PRELUDE)
        ws = r["result"]["workshop"]
        assert r["result"]["tick"] == 0 and ws["scale"] == 10 and abs(ws["gravity"][1] + 0.981) < 1e-4, r["result"]
        if mode == "headless":
            if not m.call("call", engine=eid, method="engine.mode")["gpu"]:
                SKIPPED.append("headless pictures (engine.mode gpu=false)")
            else:
                png, _ = m.screenshot(engine=eid, width=960, height=540)
                pictures = {"start": png_decode(png)[2]}
        for case, code in CASES:
            r = run(m, eid, code)
            CHECKS[case](r["result"])
            hashes[case] = r["hash"]
            results[case] = r["result"]
            if pictures is not None:
                png, cap = m.screenshot(engine=eid, width=960, height=540)
                w, h, px = png_decode(png)
                assert (w, h) == (960, 540), (w, h)
                assert colours(px) > 16, f"{case}: a rendered frame, not a single colour"
                assert px != pictures["start"], f"{case}: the picture shows what was built"
                if shots:
                    with open(os.path.join(shots, f"{case}.png"), "wb") as f:
                        f.write(png)
    finally:
        m.call("engine_stop", engine=eid)
    return hashes, results


def session(m, a, shots):
    modes = ["nogpu"] + ([] if a.no_node else ["node"]) + ([] if a.no_headless else ["headless"])
    got = {}
    for mode in modes:
        @step(f"{mode}: the five use cases through gv-mcp (one program each), their numbers checked")
        def one():
            got[mode] = use_cases(m, a, mode, shots if mode == "headless" else None)
    ref = got["nogpu"][0]
    for mode in modes[1:]:
        @step(f"{mode} reaches the state hashes nogpu does after every use case")
        def same():
            assert got[mode][0] == ref, f"{mode} {got[mode][0]} != nogpu {ref}"
    if "node" not in modes:
        SKIPPED.append("node (--no-node)")
    if "headless" not in modes:
        SKIPPED.append("headless (--no-headless)")
    r = got["nogpu"][1]
    print("       UC1 {:.2f} rad/s at {:.2f} V; held {:.2f} rad/s at {:.0f} mA; a tenth charged {:.2f} rad/s at {:.2f} V"
          .format(r["uc1_motor_crank"]["free"], r["uc1_motor_crank"]["free_volts"], r["uc1_motor_crank"]["loaded"],
                  r["uc1_motor_crank"]["amps"] * 1000, r["uc1_motor_crank"]["low"], r["uc1_motor_crank"]["low_volts"]))
    u2, u3, u4, u5 = r["uc2_button_lamp"], r["uc3_weld_snap"], r["uc4_screw_bolt"], r["uc5_machine"]
    print(f"       UC2 the hand closes it in {u2['n1']} ticks ({u2['lit']['volts']:.2f} V, {u2['lit']['current'] * 1000:.0f} mA), "
          f"opens in {u2['n2']}; the marble closes it in {u2['n3']}")
    print(f"       UC3 welded in {u3['weld_ticks']} ticks, sagged at tick {u3['sagged_at']} (torque {u3['torque']:.4f} of "
          f"yield {u3['yield']:.4f} N m), snapped at {u3['broke_at']} bent {u3['bent']:.3f} of {u3['max_bend']}")
    print(f"       UC4 screw {u4['screwed']} ticks, bolt {u4['bolted']}, out {u4['out']}; "
          f"UC5 {u5['built']}, {u5['w1'][0]:.2f} rad/s, copy {u5['w2'][1]:.2f}, spawned {u5['w3'][2]:.2f}")
    print(f"       hashes: {json.dumps(ref)}", flush=True)
    return modes


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--gv-mcp", required=True)
    ap.add_argument("--engine-bin", required=True, help="prebuilt native gravivarg")
    ap.add_argument("--node-js", help="prebuilt gravivarg.js (wasm) for the node engine")
    ap.add_argument("--packages", default=os.path.join(os.getcwd(), "packages"), help="the packages to copy")
    ap.add_argument("--target-dir", default=os.path.join(os.getcwd(), "target"),
                    help="the cargo target dir the engine builds are in (gv-mcp runs builds from there only)")
    ap.add_argument("--no-node", action="store_true")
    ap.add_argument("--no-headless", action="store_true")
    ap.add_argument("--shots", help="keep the headless pictures here (one per use case)")
    ap.add_argument("--keep", action="store_true", help="keep the temp dir")
    ap.add_argument("--launch-timeout", type=float, default=600.0)
    a = ap.parse_args()

    work = tempfile.mkdtemp(prefix="gv-workshop-e2e-")
    root = os.path.join(work, "root")
    os.makedirs(root)
    # The copies are outside the root (the engines' working directory).
    a.copies = os.path.join(work, "copies")
    for mode in ("nogpu", "node", "headless"):
        shutil.copytree(os.path.abspath(a.packages), os.path.join(a.copies, f"pk_{mode}"))
    shots = os.path.abspath(a.shots) if a.shots else None
    if shots:
        os.makedirs(shots, exist_ok=True)
    state = os.path.join(work, ".gravivarg")
    env = dict(os.environ)
    env.pop("GV_ENGINE_BIN", None)
    env["GV_DATA_DIR"] = os.path.join(work, "data")
    # The root is a temp dir (its own packages): the builds are the project's.
    env["CARGO_TARGET_DIR"] = os.path.abspath(a.target_dir)
    stderr = open(os.path.join(work, "gv-mcp.stderr"), "wb")
    m = GvMcp([os.path.abspath(a.gv_mcp), "--port", "0", "--root", root, "--state", state],
              env=env, stderr=stderr, timeout=a.launch_timeout + 60)
    print(f"workshop e2e (work dir {work})", flush=True)
    kind_file = os.path.join("core", "prefabs", "kinds", "agent_crank_stand.prefab.json")
    try:
        m.initialize()
        modes = session(m, a, shots)
        for mode in modes:
            @step(f"{mode}: machine.save wrote into its packages, a folder outside the engine's working directory")
            def saved():
                assert os.path.isfile(os.path.join(a.copies, f"pk_{mode}", kind_file)), f"{mode}: {kind_file} not in its copy"
        assert not os.path.exists(os.path.join(os.path.abspath(a.packages), kind_file)), "nothing saved into the source tree"
        assert m.close() == 0, "gv-mcp exits cleanly"
    except Exception:
        tail = open(os.path.join(work, "gv-mcp.stderr"), errors="replace").read()[-3000:]
        print("--- gv-mcp stderr (tail) ---\n" + tail, file=sys.stderr)
        logs = os.path.join(state, "logs")
        for f in sorted(os.listdir(logs)) if os.path.isdir(logs) else []:
            print(f"--- {f} (tail) ---\n" + open(os.path.join(logs, f), errors="replace").read()[-2500:], file=sys.stderr)
        a.keep = True
        raise
    finally:
        m.close()
        stderr.close()
        if a.keep:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    total = sum(t for _, t in PASSED)
    extra = f", {len(SKIPPED)} SKIPPED ({', '.join(SKIPPED)})" if SKIPPED else ""
    print(f"workshop e2e: {len(PASSED)} checks passed in {total:.1f} s{extra}")


if __name__ == "__main__":
    main()
