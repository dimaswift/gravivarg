#!/usr/bin/env python3
"""Scripted agent session against the REAL engine (apps/gravivarg + packages/), driven through
the real gv-mcp binary exactly as an MCP client (Claude Code) drives it. Run through
`cargo xtask test mcp` (after the echo-engine session), or by hand from the repo root:

  python3 tools/agent/engine_e2e.py --gv-mcp target/debug/gv-mcp \
      [--engine-bin target/debug/gravivarg] \
      [--node-js target/wasm32-unknown-emscripten/web-dev/gravivarg.js] \
      [--no-headless] [--no-node] [--metrics latency.json]

Without --engine-bin, engine_launch runs `cargo run -p gravivarg` (what an agent using .mcp.json
gets); without --node-js, the node launch builds the wasm engine itself (slow when cold).

Nothing here depends on the scene content in packages/: scene entities are discovered through
world.query, and the session spawns its own bodies (names start with "agent_") and builds on its
own bench, away from the scene.

Covers: initialize + instructions, engine_launch nogpu/headless/node, discover (summary, a group,
unknown names), world.stats/query, entity.get on a scene entity, entity.spawn of physics bodies,
sim.pause/step/step_until, snapshot save -> mutate -> diff -> load (hash restored, replay
determinism), physics.* queries, Lua (script.eval + gv.call, control-only refusal, runtime error),
save.* round trip on disk, log.mark + logs cursor, perf.stats, structured errors with hints,
atomic batch rollback, render.screenshot in headless mode (PNG decoded: right size, not one colour,
the spawned ball drawn where render.project says), the game's hands and building tools (two
players mount a motor-driven gear train through hand.*), native == headless == wasm (node) state
hashes after the same calls, MCP latency, engine_stop + clean shutdown. Python stdlib only.
"""
import argparse
import json
import os
import struct
import sys
import tempfile
import time
import zlib

sys.dont_write_bytecode = True  # keep tools/agent clean
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gvmcp import GvMcp, ToolError  # noqa: E402

METHOD_NOT_FOUND, INVALID_PARAMS = -32601, -32602
NOT_FOUND, BAD_STATE, UNSUPPORTED, SCRIPT_ERROR = 1001, 1002, 1003, 1004

PASSED, SKIPPED, METRICS = [], [], {}


def step(name):
    def deco(fn):
        def run(*a, **k):
            t0 = time.monotonic()
            r = fn(*a, **k)
            dt = time.monotonic() - t0
            PASSED.append((name, dt))
            print(f"  ok  {name} ({dt:.2f} s)", flush=True)
            return r
        return run
    return deco


def skip(name, why):
    SKIPPED.append((name, why))
    print(f"  SKIP {name}: {why}", flush=True)


def stats(samples):
    s = sorted(samples)
    return {"n": len(s), "p50": round(s[len(s) // 2], 3), "p95": round(s[min(len(s) - 1, int(len(s) * 0.95))], 3),
            "max": round(s[-1], 3)}


def timed(fn, n):
    out = []
    for _ in range(n):
        t0 = time.perf_counter()
        fn()
        out.append((time.perf_counter() - t0) * 1000.0)
    return stats(out)


# ----------------------------------------------------------------------------- PNG (stdlib only)

def png_decode(data):
    """-> (width, height, rows) for 8-bit RGB/RGBA non-interlaced PNGs; rows = list of bytes."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    pos, idat, w = 8, b"", None
    while pos < len(data):
        n, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + n]
        if kind == b"IHDR":
            w, h, depth, ctype, _, _, interlace = struct.unpack(">IIBBBBB", body)
            assert depth == 8 and ctype in (2, 6) and interlace == 0, (depth, ctype, interlace)
            bpp = 3 if ctype == 2 else 4
        elif kind == b"IDAT":
            idat += body
        elif kind == b"IEND":
            break
        pos += 12 + n
    raw, stride, rows, prev = zlib.decompress(idat), w * bpp, [], bytearray(w * bpp)
    for y in range(h):
        f, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b, c = prev[i], prev[i - bpp] if i >= bpp else 0
            if f == 1:
                line[i] = (line[i] + a) & 255
            elif f == 2:
                line[i] = (line[i] + b) & 255
            elif f == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(bytes(line))
        prev = line
    return w, h, [[tuple(r[x * bpp:x * bpp + 3]) for x in range(w)] for r in rows]


def colours(px):
    return len({p for row in px for p in row})


def near(px, x, y, r=2):
    """Pixels in a (2r+1)^2 box around (x, y)."""
    h, w = len(px), len(px[0])
    return [px[j][i] for j in range(max(0, y - r), min(h, y + r + 1)) for i in range(max(0, x - r), min(w, x + r + 1))]


# ----------------------------------------------------------------------------- the session

GROUND = {"name": "agent_ground", "components": {
    "core.Transform2D": {"pos": [0.0, -3.0]},
    "physics.RigidBody": {"kind": "fixed"},
    "physics.Collider": {"shape": {"cuboid": {"half_extents": [10.0, 0.5]}}},
    "render.Visual": {"mesh": "builtin:/prim/box?w=20&h=1&d=1"}}}
BALL = {"name": "agent_ball", "components": {
    "core.Transform2D": {"pos": [0.0, 4.0]},
    "physics.RigidBody": {"kind": "dynamic"},
    "physics.Collider": {"shape": {"circle": {"radius": 0.5}}, "restitution": 0.3},
    "render.Visual": {"mesh": "builtin:/prim/sphere?r=0.5", "tint": [1.0, 0.4, 0.1, 1.0]}}}
LUA_BOX = """
local ball = gv.find('agent_ball')[1]
gv.call('physics.apply_impulse', {entity = ball, impulse = {0.6, 2.0}})
return gv.call('entity.spawn', {name = 'agent_lua_box', components = {
  ['core.Transform2D'] = {pos = {-2, 2}},
  ['physics.RigidBody'] = {kind = 'dynamic'},
  ['physics.Collider'] = {shape = {cuboid = {half_extents = {0.4, 0.4}}}},
}}).entity
"""


def parity_sequence(m, eid):
    """The same agent calls on any engine; returns the state hashes along the way."""
    b = m.call("batch", engine=eid, calls=[{"method": "entity.spawn", "params": GROUND},
                                           {"method": "entity.spawn", "params": BALL}])
    assert b["failed"] == 0, b
    ground, ball = (r["result"]["entity"] for r in b["results"])
    h1 = m.call("step", engine=eid, ticks=90, hash=True)
    lua = m.call("call", engine=eid, method="script.eval", params={"code": LUA_BOX})
    h2 = m.call("step", engine=eid, ticks=90, hash=True)
    assert h2["tick"] == h1["tick"] + 90, (h1, h2)
    shop = workshop_sequence(m, eid)
    return {"ground": ground, "ball": ball, "box": lua["result"], "tick": shop["tick"],
            "hashes": [h1["hash"], h2["hash"]] + shop["hashes"], "speeds": shop["speeds"]}


# The game's own layer: two players' hands (apps/gravivarg, docs/systems/workshop.md) build a
# motor-driven gear train on a bench of their own, 3 m away from whatever the start scene shows.
SHOP = (3.0, 1.0)  # bench top centre, metres
HAND_RADIUS = 0.006


def workshop_sequence(m, eid):
    """Hands and building tools on any engine; every player input goes through hand.* (the
    deterministic input path). Returns the state hashes along the way."""
    def call(method, **params):
        return m.call("call", engine=eid, method=method, params=params)

    def run(ticks, hash=False):
        return m.call("step", engine=eid, ticks=ticks, hash=hash)

    def hand(p):
        return call("hand.state", player=p)["hands"][0]

    def part(e):
        return next(x for x in call("build.state")["parts"] if x["entity"] == e)

    def go(p, to, ticks):
        call("hand.move", player=p, to=to)
        run(ticks)

    def clear_above(e, layer):
        """Lowest height at which a hand over the part's origin is clear of it (query_circle)."""
        x, y0 = part(e)["pos"]
        y = y0 + 0.03
        while y > y0 - 0.03:
            q = call("physics.query_circle", center=[x, y - 0.0005], radius=HAND_RADIUS + 0.0005, depth_layer=layer)
            if any(h["entity"] == e for h in q["hits"]):
                return x, y
            y -= 0.0005
        raise AssertionError(f"nothing of {e} under x = {x}")

    def pick(p, e, layer):
        """Player p's ghost hops to the layer, comes down over the part and grips it."""
        go(p, [SHOP[0], SHOP[1] + 0.2], 1)  # the first input makes the hand
        for _ in range(8):
            now = hand(p)["layer"]
            if now == layer:
                break
            call("hand.hop", player=p, delta=1 if layer > now else -1)
            run(1)
        x, y = clear_above(e, layer)
        go(p, [x, y + 0.02], 1)
        call("hand.materialize", player=p)
        run(2)
        assert hand(p)["solid"] is True, hand(p)
        go(p, [x, y], 30)
        call("hand.grab", player=p)
        run(1)
        assert hand(p)["grip"]["target"] == e, hand(p)

    def carry(p, e, target):
        """Like a player watching the part: move the cursor by what is still missing."""
        for _ in range(16):
            c, at = hand(p)["cursor"], part(e)["pos"]
            go(p, [c[0] + target[0] - at[0], c[1] + target[1] - at[1]], 30)
            at = part(e)["pos"]
            if (at[0] - target[0]) ** 2 + (at[1] - target[1]) ** 2 < 0.0003 ** 2:
                return
        raise AssertionError(f"{e} did not reach {target}: {part(e)}")

    def mount(p, e):
        """Snap the held part one layer down onto the pin under it (retried while teeth block)."""
        for _ in range(240):
            call("hand.snap", player=p, delta=-1)
            run(1)
            note = hand(p)["note"]
            if part(e)["layer"] == 0:
                assert "locked 1" in note, note
                return
            assert note.startswith("snap: blocked by"), note
        raise AssertionError(f"{e} never fitted: {hand(p)}")

    x0, y0 = SHOP
    call("entity.spawn", name="agent_bench", components={
        "core.Transform2D": {"pos": [x0, y0 - 0.01]}, "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.3, 0.01]}}, "friction": 0.8}})
    # A motor pin and a plain pin on the bare board, a z12 and a z20 apart: 2 mm * (12 + 20) / 2.
    drive, driven = [x0 - 0.02, y0 + 0.12], [x0 + 0.012, y0 + 0.12]
    pins = []
    for kind, at in (("motor", drive), ("anchor", driven)):
        item = call("build.spawn", kind=kind, pos=at, layer=0)["entity"]
        used = call("build.use", item=item)
        assert used["made"] == kind and used["consumed"] is True, used
        pins.append(used["entity"])
    pinion = call("build.spawn", kind="gear_12", pos=[x0 - 0.1, y0 + 0.02], layer=1)["entity"]
    gear = call("build.spawn", kind="gear_20", pos=[x0 + 0.1, y0 + 0.03], layer=1)["entity"]
    run(40)
    # Both players hold a gear at once; a gear on layer 1 passes over the pins of layer 0.
    pick(1, pinion, 1)
    pick(2, gear, 1)
    carry(1, pinion, drive)
    h1 = run(1, hash=True)
    mount(1, pinion)
    call("hand.materialize", player=1, on=False)
    carry(2, gear, driven)
    mount(2, gear)
    call("hand.materialize", player=2, on=False)
    run(120)
    anchors = [a for a in call("build.state")["anchors"] if a["entity"] in pins]
    assert len(anchors) == 2 and all(a["lock"] is not None and a["layer"] == 0 for a in anchors), anchors
    # The motor turns the pinion; the gear follows at 12/20 of its speed, the other way.
    wp = wg = 0.0
    for _ in range(60):
        run(1)
        wp += call("physics.body", entity=pinion)["angvel"] / 60.0
        wg += call("physics.body", entity=gear)["angvel"] / 60.0
    assert abs(wp - 3.0) < 0.3 and abs(wg + wp * 12.0 / 20.0) < 0.03, (wp, wg)
    call("hand.leave", player=2)
    h2 = run(30, hash=True)
    assert [h["player"] for h in call("hand.state")["hands"]] == [1], "player 2 left with its hand"
    return {"tick": h2["tick"], "hashes": [h1["hash"], h2["hash"]], "speeds": [round(wp, 4), round(wg, 4)]}


def lua_lit(v):
    """A JSON value as a Luau literal."""
    if isinstance(v, dict):
        return "{" + ", ".join(f"[{json.dumps(k)}] = {lua_lit(x)}" for k, x in v.items()) + "}"
    if isinstance(v, list):
        return "{" + ", ".join(lua_lit(x) for x in v) + "}"
    if isinstance(v, bool):
        return "true" if v else "false"
    return json.dumps(v)


# parity_sequence as ONE code-mode program (the `run` tool): the same calls in the same order, so
# the state hashes must equal those of the call-by-call session on every engine.
PARITY_LUA = r"""
local hashes = {}
local ground = entity.spawn(@GROUND@).entity
local ball = entity.spawn(@BALL@).entity
local h1 = gv.step(90, true)
hashes[1] = h1.hash
do
@LUA_BOX@
end
local h2 = gv.step(90, true)
hashes[2] = h2.hash
assert(h2.tick == h1.tick + 90)

local SHOP, HAND_RADIUS = {@SHOP_X@, @SHOP_Y@}, @HAND_RADIUS@
local function run(ticks, hash) return gv.step(ticks, hash) end
local function hand_of(p) return hand.state{player = p}.hands[1] end
local function part(e)
  for _, x in ipairs(build.state{}.parts) do if x.entity == e then return x end end
end
local function go(p, to, ticks) hand.move{player = p, to = to}; run(ticks) end
local function clear_above(e, layer)
  local pos = part(e).pos
  local x, y0 = pos[1], pos[2]
  local y = y0 + 0.03
  while y > y0 - 0.03 do
    local q = physics.query_circle{center = {x, y - 0.0005}, radius = HAND_RADIUS + 0.0005, depth_layer = layer}
    for _, h in ipairs(q.hits) do if h.entity == e then return x, y end end
    y = y - 0.0005
  end
  error("nothing of " .. e .. " under x = " .. x)
end
local function pick(p, e, layer)
  go(p, {SHOP[1], SHOP[2] + 0.2}, 1)
  for _ = 1, 8 do
    local now = hand_of(p).layer
    if now == layer then break end
    hand.hop{player = p, delta = layer > now and 1 or -1}
    run(1)
  end
  local x, y = clear_above(e, layer)
  go(p, {x, y + 0.02}, 1)
  hand.materialize{player = p}
  run(2)
  assert(hand_of(p).solid == true)
  go(p, {x, y}, 30)
  hand.grab{player = p}
  run(1)
  assert(hand_of(p).grip.target == e)
end
local function carry(p, e, target)
  for _ = 1, 16 do
    local c, at = hand_of(p).cursor, part(e).pos
    go(p, {c[1] + target[1] - at[1], c[2] + target[2] - at[2]}, 30)
    at = part(e).pos
    if (at[1] - target[1]) ^ 2 + (at[2] - target[2]) ^ 2 < 0.0003 ^ 2 then return end
  end
  error(e .. " did not reach the target")
end
local function mount(p, e)
  for _ = 1, 240 do
    hand.snap{player = p, delta = -1}
    run(1)
    local note = hand_of(p).note
    if part(e).layer == 0 then assert(string.find(note, "locked 1", 1, true), note) return end
    assert(string.sub(note, 1, 17) == "snap: blocked by ", note)
  end
  error(e .. " never fitted")
end

local x0, y0 = SHOP[1], SHOP[2]
entity.spawn{name = "agent_bench", components = {
  ["core.Transform2D"] = {pos = {x0, y0 - 0.01}}, ["physics.RigidBody"] = {kind = "fixed"},
  ["physics.Collider"] = {shape = {cuboid = {half_extents = {0.3, 0.01}}}, friction = 0.8}}}
local drive, driven = {x0 - 0.02, y0 + 0.12}, {x0 + 0.012, y0 + 0.12}
local pins = {}
for _, kp in ipairs({{"motor", drive}, {"anchor", driven}}) do
  local item = build.spawn{kind = kp[1], pos = kp[2], layer = 0}.entity
  local used = build.use{item = item}
  assert(used.made == kp[1] and used.consumed == true)
  table.insert(pins, used.entity)
end
local pinion = build.spawn{kind = "gear_12", pos = {x0 - 0.1, y0 + 0.02}, layer = 1}.entity
local gear = build.spawn{kind = "gear_20", pos = {x0 + 0.1, y0 + 0.03}, layer = 1}.entity
run(40)
pick(1, pinion, 1)
pick(2, gear, 1)
carry(1, pinion, drive)
local s1 = run(1, true)
mount(1, pinion)
hand.materialize{player = 1, on = false}
carry(2, gear, driven)
mount(2, gear)
hand.materialize{player = 2, on = false}
run(120)
local wp, wg = 0, 0
for _ = 1, 60 do
  run(1)
  wp = wp + physics.body{entity = pinion}.angvel / 60
  wg = wg + physics.body{entity = gear}.angvel / 60
end
hand.leave{player = 2}
local s2 = run(30, true)
hashes[3], hashes[4] = s1.hash, s2.hash
return {ground = ground, ball = ball, tick = s2.tick, hashes = hashes, speeds = {wp, wg}}
""".replace("@GROUND@", lua_lit(GROUND)).replace("@BALL@", lua_lit(BALL)).replace("@LUA_BOX@", LUA_BOX.replace("return ", "box = ", 1)) \
    .replace("@SHOP_X@", repr(SHOP[0])).replace("@SHOP_Y@", repr(SHOP[1])).replace("@HAND_RADIUS@", repr(HAND_RADIUS))


def code_mode(m, eid, ref, label):
    """parity_sequence through ONE `run`: the same hashes as call by call, in one round trip."""
    n0, b0, t0 = m._next, m.reply_bytes, time.monotonic()
    r = m.call("run", engine=eid, code=PARITY_LUA, timeout_s=300, timeout=360)
    METRICS.setdefault("parity_by_run", {})[label] = {"requests": m._next - n0, "reply_bytes": m.reply_bytes - b0,
                                                      "s": round(time.monotonic() - t0, 2)}
    got = r["result"]
    assert got["hashes"] == ref["hashes"] and got["tick"] == ref["tick"], f"{label} run {got} != calls {ref}"
    wp, wg = got["speeds"]
    assert abs(wp - 3.0) < 0.3 and abs(wg + wp * 12.0 / 20.0) < 0.03, got["speeds"]
    assert r["ticks_run"] > 400 and r["tick"] == ref["tick"], r
    return r


def launch(m, mode, a, **kw):
    t0 = time.monotonic()
    args = {"mode": mode, "timeout_s": a.launch_timeout}
    if mode in ("nogpu", "headless") and a.engine_bin:
        args["bin"] = os.path.abspath(a.engine_bin)
    if mode == "node" and a.node_js:
        args["bin"] = os.path.abspath(a.node_js)
    args.update(kw)
    r = m.call("engine_launch", timeout=a.launch_timeout + 30, **args)
    assert r.get("ready", True) is not False, f"{mode} engine not ready: {r}"
    METRICS.setdefault("launch_s", {})[mode] = round(time.monotonic() - t0, 2)
    return r


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--gv-mcp", required=True)
    ap.add_argument("--engine-bin", help="prebuilt native gravivarg (default: engine_launch runs cargo run -p gravivarg)")
    ap.add_argument("--node-js", help="prebuilt gravivarg.js (wasm32-unknown-emscripten) for the node engine")
    ap.add_argument("--root", default=os.getcwd(), help="project root (packages/ live there)")
    ap.add_argument("--no-headless", action="store_true", help="skip the headless (GPU) part")
    ap.add_argument("--no-node", action="store_true", help="skip the wasm-under-node part")
    ap.add_argument("--launch-timeout", type=float, default=600.0, help="seconds per engine_launch (cold builds)")
    ap.add_argument("--metrics", help="write the latency measurements as JSON to this file")
    a = ap.parse_args()

    work = tempfile.mkdtemp(prefix="gv-engine-e2e-")
    state = os.path.join(work, ".gravivarg")
    env = dict(os.environ)
    env.pop("GV_ENGINE_BIN", None)  # the launch path under test is explicit (bin, or cargo run)
    env["GV_DATA_DIR"] = os.path.join(work, "data")  # save games go to the temp dir, not the repo
    stderr = open(os.path.join(work, "gv-mcp.stderr"), "wb")
    cmd = [os.path.abspath(a.gv_mcp), "--port", "0", "--root", os.path.abspath(a.root), "--state", state]
    print(f"engine e2e (state in {state})", flush=True)
    m = GvMcp(cmd, env=env, stderr=stderr, timeout=a.launch_timeout + 60)
    try:
        session(m, a, state)
    except Exception:
        tail = open(os.path.join(work, "gv-mcp.stderr"), errors="replace").read()[-3000:]
        print("--- gv-mcp stderr (tail) ---\n" + tail, file=sys.stderr)
        for f in sorted(os.listdir(os.path.join(state, "logs"))) if os.path.isdir(os.path.join(state, "logs")) else []:
            text = open(os.path.join(state, "logs", f), errors="replace").read()[-2000:]
            print(f"--- {f} (tail) ---\n{text}", file=sys.stderr)
        raise
    finally:
        m.close()
    print("latency (ms unless noted): " + json.dumps(METRICS))
    if a.metrics:
        with open(a.metrics, "w") as f:
            json.dump(METRICS, f, indent=1)
    total = sum(t for _, t in PASSED)
    extra = f", {len(SKIPPED)} SKIPPED ({', '.join(n for n, _ in SKIPPED)})" if SKIPPED else ""
    print(f"engine e2e: {len(PASSED)} checks passed in {total:.1f} s{extra}")


def session(m, a, state):
    @step("initialize: instructions name the launch modes, tools have strict schemas")
    def init():
        m.initialize()
        assert m.server_info["name"] == "gv-mcp"
        for word in ("nogpu", "headless", "node", "discover", "run {code}", "luau", "snapshot.save"):
            assert word in m.instructions, word
        assert "run" in m.tools and "luau" in json.dumps(m.tools["discover"]["inputSchema"]), m.tools.keys()
        modes = m.tools["engine_launch"]["inputSchema"]
        assert "node" in json.dumps(modes), "engine_launch offers mode node"
    init()

    @step("engine_launch nogpu: the real gravivarg boots packages/ and starts paused")
    def boot():
        r = launch(m, "nogpu", a)
        e = r["engine"]
        assert e["client_name"].startswith("gravivarg") and e["target"] == "native", e
        assert {"physics", "script", "persist", "render", "assets"} <= set(e["plugins"]), e["plugins"]
        assert r["status"]["paused"] is True and r["status"]["tick"] == 0, r["status"]
        # engine_launch waited for engine.wait_ready: the start scene and its colliders are loaded.
        assert r["content"]["ready"] is True, r
        mode = m.call("call", method="engine.mode")
        assert mode["mode"] == "nogpu" and mode["gpu"] is False and mode["loading"] == 0, mode
        assert mode["loading_gates"] == {}, mode
        again = m.call("call", method="engine.wait_ready", params={"timeout_s": 5})
        assert again["ready"] is True and again["tick"] == 0, again
        assert "<token>" in json.dumps(mode) or "control-token" not in json.dumps(mode), "token redacted"
        return e["id"]
    native = boot()

    @step("parity sequence on native nogpu (batch spawn, step, Lua, step; hashes)")
    def parity_native():
        n0, b0, t0 = m._next, m.reply_bytes, time.monotonic()
        r = parity_sequence(m, native)
        METRICS["parity_by_calls"] = {"requests": m._next - n0, "reply_bytes": m.reply_bytes - b0,
                                      "s": round(time.monotonic() - t0, 2)}
        return r
    ref = parity_native()
    ball, ground, box = ref["ball"], ref["ground"], ref["box"]

    @step("code mode: run (values, globals, errors with the line, the hold, luau declarations)")
    def code_basics():
        r = m.call("run", code="print('hi')\nagent_n = world.stats{}.entities\nreturn agent_n")
        assert r["result"] == m.call("call", method="world.stats")["entities"] and r["output"] == ["hi"], r
        assert m.call("run", code="agent_n + 1")["result"] == r["result"] + 1, "globals persist"
        e = m.expect_error("run", code="local t = nil\nreturn t.x")
        assert e["code"] == SCRIPT_ERROR and e["data"]["kind"] == "runtime" and e["data"]["line"] == 2, e
        e = m.expect_error("run", code="entity.spawn{components = {['physics.Colider'] = {}}}")
        assert e["data"]["kind"] == "api" and "physics.Collider" in e["data"]["api_error"]["data"]["similar"], e
        e = m.expect_error("run", code="entity.spwan{}")
        assert "entity.spawn" in e["data"]["message"], e
        t = m.call("discover", luau=True, method="build.spawn")
        assert "function build.spawn(" in t, t
        # A program that waits for content its own ticks load: like the step tool.
        s = m.call("run", code="return gv.step(5)")
        assert s["result"]["ticks_run"] == 5, s
    code_basics()

    @step("discover: summary, one group with schemas, unknown names -> similar")
    def discover():
        d = m.call("discover")
        names = {x["name"] for x in d["methods"]}
        want = {"sim.step", "sim.step_until", "entity.spawn", "entity.get", "world.query", "snapshot.save",
                "snapshot.diff", "physics.raycast", "script.eval", "save.write", "save.load", "log.tail",
                "perf.stats", "render.screenshot", "control.quit"}
        assert want <= names, want - names
        assert {"entity", "physics", "script", "save", "render"} <= set(d["groups"]), d["groups"]
        assert "physics.RigidBody" in d["component_names"], d["component_names"]
        g = m.call("discover", group="entity")
        spawn = next(x for x in g["methods"] if x["name"] == "entity.spawn")
        assert spawn["params"]["properties"]["components"]["description"], spawn
        assert "component_names" not in g and "groups" not in g, "group replies are trimmed"
        e = m.expect_error("discover", method="entity.spawm")
        assert e["code"] == METHOD_NOT_FOUND and "entity.spawn" in e["data"]["similar"], e
        e = m.expect_error("discover", group="phys")
        assert e["code"] == INVALID_PARAMS and e["data"]["similar"] == ["physics"], e
        METRICS["discover_bytes"] = {"summary": len(json.dumps(d)), "group_entity": len(json.dumps(g))}
    discover()

    @step("world.stats, world.query, entity.find + entity.get on a scene entity")
    def inspect():
        st = m.call("call", method="world.stats")
        q = m.call("call", method="world.query", params={"include": ["*"], "limit": 1000})
        assert q["total"] == st["entities"] == len(q["entities"]), (st, q["total"])
        ours = {x["entity"] for x in q["entities"] if (x.get("name") or "").startswith("agent_")}
        assert {ball, ground, box} <= ours, ours
        scene = [x for x in q["entities"] if x["entity"] not in ours]
        if not scene:
            skip("entity.get on a scene entity", "the start scene spawned no entities")
            return
        pick = next((x for x in scene if x.get("name")), scene[0])
        got = m.call("call", method="entity.get", params={"entity": pick["entity"]})
        assert got["components"] == pick["components"], (got, pick)
        if pick.get("name"):
            found = m.call("call", method="entity.find", params={"name": pick["name"]})
            assert pick["entity"] in json.dumps(found), found
    inspect()

    @step("entity.spawn physics bodies; physics.body/stats/raycast/query_point/contacts")
    def physics():
        body = m.call("call", method="physics.body", params={"entity": ball})
        assert body["kind"] == "dynamic" and body["collider"]["status"] == "ready", body
        ps = m.call("call", method="physics.stats")
        assert ps["bodies"] >= 3 and ps["collider_errors"] == [], ps
        x, y = body["pos"]
        # From just above the ball: where it comes to rest depends on the scene's gravity (the
        # workshop's scale), and the workshop's ceiling may be above it.
        hit = m.call("call", method="physics.raycast", params={"origin": [x, y + 1.0], "dir": [0.0, -1.0]})["hit"]
        assert hit and hit["entity"] == ball and abs(hit["point"][1] - (y + 0.5)) < 0.05, (hit, body["pos"])
        qp = m.call("call", method="physics.query_point", params={"point": [9.5, -3.0]})
        assert [h["entity"] for h in qp["hits"]] == [ground], qp
        drop = m.call("call", method="entity.spawn", params={"name": "agent_drop", "components": {
            "core.Transform2D": {"pos": [-6.0, 3.0]}, "physics.RigidBody": {"kind": "dynamic"},
            "physics.Collider": {"shape": {"circle": {"radius": 0.5}}}}})["entity"]
        return drop
    drop = physics()

    @step("sim.pause, sim.step, sim.step_until (a dropped body reaches the ground)")
    def stepping():
        assert m.call("call", method="sim.pause")["paused"] is True
        t0 = m.call("call", method="sim.status")["tick"]
        assert m.call("step", ticks=1)["tick"] == t0 + 1
        r = m.call("call", method="sim.step_until", params={"max_ticks": 600, "until": {
            "entity": drop, "component": "core.Transform2D", "pointer": "/pos/1", "op": "lt", "value": -1.9}})
        assert r["met"] is True and 0 < r["ticks_run"] < 600 and r["value"] < -1.9, r
        # contacts come from the narrow phase of the next steps (they lag the pose by ~2 ticks)
        m.call("step", ticks=5)
        c = m.call("call", method="physics.contacts", params={"entity": drop})
        assert any(x["b"] == ground for x in c["contacts"]), c
    stepping()

    @step("snapshot.save -> mutate -> snapshot.diff -> snapshot.load restores the hash; replay")
    def snapshots():
        s = m.call("call", method="snapshot.save", params={"slot": "agent_before"})
        assert m.call("call", method="snapshot.hash")["hash"] == s["hash"], s
        m.call("call", method="entity.patch", params={"entity": ball, "component": "core.Transform2D",
                                                      "pointer": "/pos/0", "value": 5.0})
        m.call("step", ticks=30)
        d = m.call("call", method="snapshot.diff", params={"a": "agent_before", "b": "current", "eps": 1e-6})
        assert d["identical"] is False and ball in d["components"].get("core.Transform2D", {}), d
        assert d["tick_b"] == d["tick_a"] + 30, d
        r = m.call("call", method="snapshot.load", params={"slot": "agent_before"})
        assert r["hash"] == s["hash"] and m.call("call", method="snapshot.hash")["hash"] == s["hash"], r
        h1 = m.call("step", ticks=45, hash=True)["hash"]
        m.call("call", method="snapshot.load", params={"slot": "agent_before"})
        h2 = m.call("step", ticks=45, hash=True)["hash"]
        assert h1 == h2, (h1, h2)
    snapshots()

    @step("Lua: script.eval + gv.call; control-only refused with a hint; runtime error shape")
    def lua():
        n = m.call("call", method="world.stats")["entities"]
        r = m.call("call", method="script.eval", params={"code": "print('from lua'); return gv.call('world.stats', {}).entities"})
        assert r["result"] == n and r["output"] == ["from lua"], r
        r = m.call("call", method="script.eval", params={"code": "return gv.find('agent_ball')"})
        assert r["result"] == [ball], r
        e = m.expect_error("call", method="script.eval", params={"code": "return gv.call('sim.step', {ticks = 1})"})
        assert e["code"] == SCRIPT_ERROR and "control-plane only" in e["message"] and e["data"]["hint"], e
        e = m.expect_error("call", method="script.eval", params={"code": "local t = nil\nreturn t.x"})
        assert e["code"] == SCRIPT_ERROR and e["data"]["kind"] == "runtime" and e["data"]["traceback"], e
    lua()

    @step("save.write -> step -> save.load restores the state hash; save.list/info/delete")
    def saves():
        h = m.call("call", method="snapshot.hash")["hash"]
        w = m.call("call", method="save.write", params={"name": "agent_e2e", "label": "engine e2e"})
        assert w["state_hash"] == h and w["location"].startswith(os.path.join(os.path.dirname(state), "data")), w
        h2 = m.call("step", ticks=30, hash=True)["hash"]
        assert h2 != h
        lst = m.call("call", method="save.list")
        assert any(s["name"] == "agent_e2e" for s in lst["saves"]), lst
        info = m.call("call", method="save.info", params={"name": "agent_e2e"})
        assert info["header"]["label"] == "engine e2e" if "header" in info else info["label"] == "engine e2e", info
        r = m.call("call", method="save.load", params={"name": "agent_e2e"})
        assert r["state_hash"] == h and r["missing_packages"] == [], r
        assert m.call("call", method="snapshot.hash")["hash"] == h
        METRICS["save_ms"] = {"write": round(w["ms"], 2), "load": round(r["ms"], 2)}
        m.call("call", method="save.delete", params={"name": "agent_e2e"})
        assert not any(s["name"] == "agent_e2e" for s in m.call("call", method="save.list")["saves"])
    saves()

    @step("log.mark + logs (target filter, cursor) + log.tail")
    def logs():
        m.call("call", method="log.mark", params={"text": "agent-e2e-marker"})
        lg = m.call("logs", target="agent", limit=50)
        assert any("agent-e2e-marker" in x for x in lg["lines"]), lg
        again = m.call("logs", target="agent", after=lg["cursor"])
        assert not any("agent-e2e-marker" in x for x in again["lines"]), again
        t = m.call("call", method="log.tail", params={"limit": 5})
        assert t["records"] and "cursor" in t, t
    logs()

    @step("perf.stats: tick and system timings")
    def perf():
        p = m.call("call", method="perf.stats")
        assert p["tick"]["count"] > 0 and any(k.startswith("physics.") for k in p["systems"]), p
        assert "control.request" in p["spans"], p["spans"].keys()
    perf()

    @step("structured errors: unknown method/field/component/entity carry hints")
    def errors():
        e = m.expect_error("call", method="entity.spawm")
        assert e["code"] == METHOD_NOT_FOUND and "entity.spawn" in e["data"]["similar"] and e["data"]["hint"], e
        e = m.expect_error("call", method="entity.get", params={"id": ball})
        assert e["code"] == INVALID_PARAMS and "entity" in e["message"] and e["data"]["params_schema"], e
        e = m.expect_error("call", method="entity.spawn", params={"components": {"physics.Colider": {}}})
        assert e["code"] == INVALID_PARAMS and "physics.Collider" in e["data"]["similar"], e
        e = m.expect_error("call", method="entity.spawn", params={"components": {"physics.Collider": {"shape": {"circle": {}}}}})
        assert e["code"] == INVALID_PARAMS and "radius" in e["message"] and e["data"]["hint"], e
        e = m.expect_error("call", method="entity.get", params={"entity": "4000v0"})
        assert e["code"] == NOT_FOUND, e
        e = m.expect_error("screenshot")
        assert e["code"] == UNSUPPORTED and "headless" in e["data"]["hint"] and "engine_launch" in e["data"]["tool_hint"], e
    errors()

    @step("atomic batch rolls back on failure")
    def atomic():
        n = m.call("call", method="world.stats")["entities"]
        try:
            m.call("batch", atomic=True, calls=[
                {"method": "entity.spawn", "params": {"name": "agent_ghost"}},
                {"method": "entity.despawn", "params": {"entity": "4000v0"}}])
            raise AssertionError("atomic batch should fail")
        except ToolError as e:
            assert e.payload["rolled_back"] is True and e.payload["failed"] == 1, e.payload
        assert m.call("call", method="world.stats")["entities"] == n
    atomic()

    @step("latency: call sim.status x200, step 60 ticks x50, batch of 5 reads x50 (native nogpu)")
    def latency():
        METRICS["native_call_sim_status_ms"] = timed(lambda: m.call("call", method="sim.status"), 200)
        walls = []

        def step60():
            walls.append(m.call("step", ticks=60)["wall_ms"])
        METRICS["native_step60_ms"] = timed(step60, 50)
        METRICS["native_step60_engine_wall_ms"] = stats(walls)
        reads = [{"method": x} for x in ("sim.status", "world.stats", "physics.stats", "perf.stats", "snapshot.hash")]
        METRICS["native_batch5_ms"] = timed(lambda: m.call("batch", calls=reads), 50)
        assert METRICS["native_call_sim_status_ms"]["p50"] < 50, METRICS
    latency()

    @step("code mode: parity_sequence as ONE run on a fresh nogpu engine == the call-by-call hashes")
    def code_parity():
        eid = launch(m, "nogpu", a)["engine"]["id"]
        code_mode(m, eid, ref, "native")
        m.call("engine_stop", engine=eid)
    code_parity()

    if a.no_headless:
        skip("headless screenshot + parity", "--no-headless")
    else:
        headless(m, a, ref)

    if a.no_node:
        skip("wasm (node) parity", "--no-node")
    else:
        @step("engine_launch node: wasm build reaches the native state hashes")
        def node():
            r = launch(m, "node", a)
            eid = r["engine"]["id"]
            assert r["engine"]["target"] == "web" and r["status"]["paused"] is True, r
            mode = m.call("call", method="engine.mode", engine=eid)
            # the token reaches node through GV_CONTROL_TOKEN (gv_platform::web::import_node_env),
            # never through argv, where `ps` would show it
            assert mode["platform"] == "web" and not any("control-token" in x for x in mode["args"]), mode
            got = parity_sequence(m, eid)
            assert got["hashes"] == ref["hashes"] and got["tick"] == ref["tick"], f"wasm {got} != native {ref}"
            METRICS["node_call_sim_status_ms"] = timed(lambda: m.call("call", method="sim.status", engine=eid), 100)
            METRICS["node_step60_ms"] = timed(lambda: m.call("step", ticks=60, engine=eid), 10)
            # every control message wakes the node engine (Engine::pump_message); before, each
            # call waited for the next frame of the ~16 ms main loop (p50 ≈ 17 ms)
            assert METRICS["node_call_sim_status_ms"]["p50"] < 8, METRICS["node_call_sim_status_ms"]
            m.call("engine_stop", engine=eid)
            # Code mode in the wasm engine: the same program, the same hashes.
            eid = launch(m, "node", a)["engine"]["id"]
            code_mode(m, eid, ref, "node")
            m.call("engine_stop", engine=eid)
        node()

    @step("engine_list + engine_stop all + clean shutdown")
    def shutdown():
        lst = m.call("engine_list")
        assert any(e["state"] == "connected" for e in lst["engines"]), lst
        stopped = m.call("engine_stop", all=True)["stopped"]
        assert all(s["stopped"] for s in stopped), stopped
        assert m.close() == 0
        assert not os.path.exists(os.path.join(state, "bridge.json")), "discovery file removed on exit"
    shutdown()


def headless(m, a, ref):
    @step("engine_launch headless: same hashes as nogpu for the same calls")
    def boot():
        r = launch(m, "headless", a)
        eid = r["engine"]["id"]
        mode = m.call("call", method="engine.mode", engine=eid)
        return eid, mode
    eid, mode = boot()
    if not mode["gpu"]:
        skip("headless screenshot", "no GPU in headless mode on this machine (engine.mode gpu=false)")
        m.call("engine_stop", engine=eid)
        return

    @step("render.screenshot (headless): PNG of the asked size, not one colour, ball drawn")
    def shot():
        png0, cap0 = m.screenshot(engine=eid, width=320, height=180)
        got = parity_sequence(m, eid)
        assert got["hashes"] == ref["hashes"], f"headless {got['hashes']} != nogpu {ref['hashes']}"
        png1, cap1 = m.screenshot(engine=eid, width=320, height=180)
        assert cap1["tick"] == got["tick"] and os.path.isfile(cap1["path"]), cap1
        w0, h0, start = png_decode(png0)
        w, h, _ = png_decode(png1)
        assert (w0, h0) == (w, h) == (320, 180), (w0, h0, w, h)
        assert colours(start) > 16, "a rendered frame, not a single colour"
        # Content-agnostic: the start scene's camera frames whatever the package shows, so the
        # agent adds its own camera on its bodies (highest priority wins) -- as an agent would.
        pos = m.call("call", method="entity.get", engine=eid, params={"entity": got["ball"]})["components"]["core.Transform2D"]["pos"]
        m.call("call", method="entity.spawn", engine=eid, params={"name": "agent_camera", "components": {
            "render.Camera": {"projection": {"ortho": {"height": 8.0}}, "position": [pos[0], pos[1] + 1.0, 12.0],
                              "target": [pos[0], pos[1] + 1.0, 0.0], "priority": 1000}}})
        png1, _ = m.screenshot(engine=eid, width=320, height=180)
        m.call("call", method="entity.patch", engine=eid,
               params={"entity": got["ball"], "component": "render.Visual", "pointer": "/visible", "value": False})
        png2, _ = m.screenshot(engine=eid, width=320, height=180)
        m.call("call", method="entity.patch", engine=eid,
               params={"entity": got["ball"], "component": "render.Visual", "pointer": "/visible", "value": True})
        _, _, after = png_decode(png1)
        _, _, before = png_decode(png2)
        assert colours(after) > 16, "a rendered frame, not a single colour"
        assert before != after, "hiding the ball changed the image"
        p = m.call("call", method="render.project", engine=eid,
                   params={"entities": [got["ball"]], "width": 320, "height": 180})["points"][0]
        assert p["on_screen"], p
        x, y = int(round(p["pixel"][0])), int(round(p["pixel"][1]))
        ball_px = near(after, x, y)
        bg_px = near(before, x, y)
        assert set(ball_px).isdisjoint(bg_px), f"ball pixels at {(x, y)} look like the background"
        # the tinted ball is orange-ish: more red than blue at its centre
        r, g, b = after[y][x]
        assert r > b, (r, g, b)
        return got
    shot()

    @step("latency: screenshot 320x180 x20, 1280x720 x5 (headless)")
    def latency():
        METRICS["headless_screenshot_320x180_ms"] = timed(lambda: m.screenshot(engine=eid, width=320, height=180), 20)
        METRICS["headless_screenshot_1280x720_ms"] = timed(lambda: m.screenshot(engine=eid, width=1280, height=720), 5)
        METRICS["headless_step60_ms"] = timed(lambda: m.call("step", ticks=60, engine=eid), 20)
    latency()
    m.call("engine_stop", engine=eid)


if __name__ == "__main__":
    main()
