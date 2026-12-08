#!/usr/bin/env python3
"""Asset bundles end to end, as an agent does it through the real gv-mcp (docs/systems/bundles.md).
Run by `cargo xtask test mcp`, or by hand from the repo root:

  python3 tools/agent/bundle_e2e.py --gv-mcp target/debug/gv-mcp \
      --engine-bin target/debug/gravivarg \
      [--node-js target/wasm32-unknown-emscripten/web-dev/gravivarg.js] [--no-node] [--web]

The machine is the clockwork in tools/agent/clockwork/ (README.md there). In one code-mode program
(`run`), engine A (nogpu) drafts the bundle: its Lua, prefab and scene, sounds it renders from
its own synths, a dial texture and the README. It then tries the machine and exports one .gvpk. A
local HTTP server (with CORS) serves the file. Then:
  - engine B (native nogpu) downloads it (pinned by sha256). There, a package written in B (a
    "keeper" bundle that depends on clockwork) drives the clock through gv.import, and the agent
    drives it through script.call;
  - engine C (the wasm build under node) does the same and must reach the same state hash;
  - engine D boots with --bundle=<url> --scene=clockwork:/scenes/clock.scene.json;
  - refusals: a wrong sha256, a missing file and a bundle that would replace core say why;
  - --web: the browser build downloads it cross-origin (?bundle=...) in headless Chrome.
Python stdlib only; temp files go to $TMPDIR/gv-bundle-e2e-* and are removed at the end.
"""
import argparse
import base64
import hashlib
import http.server
import json
import os
import shutil
import struct
import sys
import tempfile
import threading
import time
import zlib

sys.dont_write_bytecode = True  # keep tools/agent clean
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from gvmcp import GvMcp, ToolError  # noqa: E402

NOT_FOUND, BAD_STATE, INVALID_PARAMS = 1001, 1002, -32602
CLOCKWORK = os.path.join(HERE, "clockwork")
PASSED, SKIPPED = [], []


def step(name):
    def deco(fn):
        t0 = time.monotonic()
        r = fn()
        dt = time.monotonic() - t0
        PASSED.append((name, dt))
        print(f"  ok  {name} ({dt:.2f} s)", flush=True)
        return r
    return deco


def lua_lit(text):
    eq = "=" * 6
    assert f"]{eq}]" not in text
    return f"[{eq}[\n{text}]{eq}]"


def read(rel):
    with open(os.path.join(CLOCKWORK, rel)) as f:
        return f.read()


# ----------------------------------------------------------------------------- the dial texture
def png(width, height, pixel):
    """RGBA PNG from pixel(x, y) -> (r, g, b, a), stdlib only, deterministic bytes."""
    rows = b"".join(b"\x00" + b"".join(bytes(pixel(x, y)) for x in range(width)) for y in range(height))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


def dial_png(size=128):
    """A clock dial: ivory face, brass rim, twelve hour marks (longer at 12, 3, 6, 9)."""
    import math
    c = (size - 1) / 2.0
    marks = [(math.sin(k * math.pi / 6), -math.cos(k * math.pi / 6), 0.62 if k % 3 == 0 else 0.72) for k in range(12)]

    def pixel(x, y):
        dx, dy = x - c, y - c
        r = math.hypot(dx, dy) / c
        if r > 1.0:
            return (0, 0, 0, 0)
        if r > 0.9:
            return (181, 140, 60, 255)  # brass rim
        for sx, sy, inner in marks:
            along = (dx * sx + dy * sy) / c
            across = abs(dx * sy - dy * sx) / c
            if inner < along < 0.86 and across < 0.025:
                return (40, 34, 30, 255)
        if r < 0.05:
            return (40, 34, 30, 255)  # the hand's pivot
        return (238, 230, 210, 255)  # ivory face
    return png(size, size, pixel)


# ----------------------------------------------------------------------------- programs (Luau)
def author_program(dial_b64):
    files = {p: read(p) for p in ("scripts/main.lua", "scripts/movement.lua", "prefabs/clock.prefab.json",
                                   "scenes/clock.scene.json", "README.md")}
    writes = "\n".join(f'bundle.write{{path = "clockwork:/{p}", text = {lua_lit(t)}}}' for p, t in files.items())
    return f'''
local out = {{}}
out.new = bundle.new{{id = "clockwork", name = "Clockwork", version = "1.0.0", main = "scripts/main.lua",
  readme = "README.md", description = "A wind-up clock movement: spring, gear train, escapement, hammer",
  dependencies = {{core = ">=0.1"}}}}
{writes}
bundle.write{{path = "clockwork:/textures/dial.png", base64 = "{dial_b64}"}}

-- Sounds: render the engine's own synths to WAV files of the bundle.
local SOUNDS = {{
  tick = {{"synth:click?freq=2600&decay=0.01&gain=0.7", 0.08}},
  strike = {{"synth:clank?freq=880&decay=0.6&brightness=0.8", 0.7}},
  wind = {{"synth:ratchet?clicks=6&rate=20&freq=2200", 0.4}},
  rundown = {{"synth:clank?freq=300&decay=0.3", 0.4}},
}}
out.sounds = {{}}
for _, name in ipairs({{"tick", "strike", "wind", "rundown"}}) do
  local s = SOUNDS[name]
  audio.stop{{all = true}}
  audio.play{{sound = s[1]}}
  local r = audio.render_offline{{seconds = s[2], channels = 1, wav = true}}
  out.sounds[name] = {{peak = r.peak, frames = r.frames}}
  bundle.write{{path = "clockwork:/sounds/" .. name .. ".wav", base64 = r.wav_base64}}
end

-- The bundle rules hold for drafts too: no native code.
local ok, e = pcall(bundle.write, {{path = "clockwork:/bin/tool.dylib", text = "x"}})
out.refused_kind = not ok and tostring(e)

-- Try it here first.
script.load_mod{{package = "clockwork", src = "clockwork:/scripts/main.lua"}}
local function clock(fn, ...) return script.call{{package = "clockwork", ["function"] = fn, args = {{...}}}}.result end
local id = clock("build", 0, 0)
clock("wind", id, 4)
out.start = clock("state", id)
gv.step(600)
out.after = clock("state", id)
-- The gears by the movement's own refs (the workshop scene has a "wheel" of its own).
local refs = gv.get(id, "script.Script").vars
out.pinion = physics.body{{entity = refs.pinion}}.angvel
out.wheel = physics.body{{entity = refs.wheel}}.angvel
out.errors = script.errors{{limit = 10}}.errors
return out
'''


def use_program(url, sha):
    keeper = read("keeper.lua")
    return f'''
local out = {{}}
out.download = bundle.download{{url = "{url}", sha256 = "{sha}"}}
out.info = bundle.info{{id = "clockwork"}}
-- Another package, written here, that drives the machine through its api (gv.import).
bundle.new{{id = "keeper", dependencies = {{clockwork = ">=1.0"}}}}
bundle.write{{path = "keeper:/scripts/keeper.lua", text = {lua_lit(keeper)}}}
local function clock(fn, ...) return script.call{{package = "clockwork", ["function"] = fn, args = {{...}}}}.result end
local id = clock("build", 0, 0)
clock("wind", id, 2)
clock("set_speed", id, 8)
local keeper = entity.spawn{{name = "keeper", components = {{["script.Script"] = {{src = "keeper:/scripts/keeper.lua",
  vars = {{clock = id, low = 0.5, turns = 3}}}}}}}}.entity
gv.step(900)
out.state = clock("state", id)
out.keeper = gv.get(keeper, "script.Script").vars
local ok, e = pcall(script.call, {{package = "clockwork", ["function"] = "set_speed", args = {{id, 99}}}})
out.bad_speed = not ok and tostring(e)
out.errors = script.errors{{limit = 10}}.errors
out.tick, out.hash = gv.tick(), gv.hash()
return out
'''


# ----------------------------------------------------------------------------- HTTP server
class Handler(http.server.SimpleHTTPRequestHandler):
    log = []

    def end_headers(self):
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Cache-Control", "no-store")
        super().end_headers()

    def log_message(self, fmt, *args):
        Handler.log.append(f"{self.command} {self.path} {args[1] if len(args) > 1 else ''}")


def serve(directory):
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), lambda *a, **k: Handler(*a, directory=directory, **k))
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, f"http://127.0.0.1:{srv.server_address[1]}"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--gv-mcp", required=True)
    ap.add_argument("--engine-bin", required=True, help="prebuilt native gravivarg")
    ap.add_argument("--node-js", help="prebuilt gravivarg.js (wasm) for the node engine")
    ap.add_argument("--root", default=os.getcwd(), help="project root (packages/ live there)")
    ap.add_argument("--no-node", action="store_true")
    ap.add_argument("--web", action="store_true", help="also download in headless Chrome (needs Chrome)")
    ap.add_argument("--keep", action="store_true", help="keep the temp dir (the exported bundle)")
    ap.add_argument("--launch-timeout", type=float, default=600.0)
    a = ap.parse_args()

    work = tempfile.mkdtemp(prefix="gv-bundle-e2e-")
    www = os.path.join(work, "www")
    os.makedirs(www)
    state = os.path.join(work, ".gravivarg")
    env = dict(os.environ)
    env.pop("GV_ENGINE_BIN", None)
    env["GV_DATA_DIR"] = os.path.join(work, "data")
    stderr = open(os.path.join(work, "gv-mcp.stderr"), "wb")
    srv, base = serve(www)
    m = GvMcp([os.path.abspath(a.gv_mcp), "--port", "0", "--root", os.path.abspath(a.root), "--state", state],
              env=env, stderr=stderr, timeout=a.launch_timeout + 60)
    print(f"bundle e2e (work dir {work}, files at {base})", flush=True)
    try:
        m.initialize()
        session(m, a, www, base)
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
        srv.shutdown()
        stderr.close()
        if a.keep:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    total = sum(t for _, t in PASSED)
    extra = f", {len(SKIPPED)} SKIPPED ({', '.join(SKIPPED)})" if SKIPPED else ""
    print(f"bundle e2e: {len(PASSED)} checks passed in {total:.1f} s{extra}")


def launch(m, a, mode, **kw):
    args = {"mode": mode, "timeout_s": a.launch_timeout}
    if mode in ("nogpu", "headless"):
        args["bin"] = os.path.abspath(a.engine_bin)
    if mode == "node" and a.node_js:
        args["bin"] = os.path.abspath(a.node_js)
    args.update(kw)
    r = m.call("engine_launch", timeout=a.launch_timeout + 30, **args)
    assert r.get("ready", True) is not False, f"{mode} engine not ready: {r}"
    return r["engine"]["id"]


def run(m, eid, code):
    return m.call("run", engine=eid, code=code, timeout_s=300, timeout=360)


def session(m, a, www, base):
    dial = dial_png()
    out = {}

    @step("engine A drafts the clockwork in one program: Lua, prefab, scene, README, a dial PNG and sounds it renders")
    def author():
        eid = launch(m, a, "nogpu")
        r = run(m, eid, author_program(base64.b64encode(dial).decode()))["result"]
        assert not r["errors"], r["errors"]
        assert "kind" in r["refused_kind"] or "dylib" in r["refused_kind"], r["refused_kind"]
        for name, s in r["sounds"].items():
            assert s["peak"] > 0.05 and s["frames"] > 1000, (name, s)
        st, after = r["start"], r["after"]
        assert st["wound"] == 4 and st["running"] is True, st
        # 600 ticks at 6 rad/s pinion: the wheel (hand) turns 6 * 12/32 / 2pi * 10 s = 3.6 turns,
        # the spring unwinds 3.6 * 32/12 / 4 = 2.4 turns; one strike per turn; 12 beats per turn.
        assert 3.0 < after["turns"] < 4.0, after
        assert 1.3 < 4 - after["wound"] < 2.8, after
        assert after["strikes"] in (3, 4) and 36 <= after["beats"] <= 48, after
        assert abs(r["pinion"] - 6.0) < 1.5 and r["wheel"] < 0, (r["pinion"], r["wheel"])
        print(f"       after 600 ticks: {json.dumps(after, sort_keys=True)}; pinion {r['pinion']:.2f} rad/s", flush=True)
        out["author"] = eid

    @step("bundle.export: one reproducible .gvpk with its sha256; bundle.info shows the README")
    def export():
        path = os.path.join(www, "clockwork.gvpk")
        r = m.call("call", engine=out["author"], method="bundle.export", params={"id": "clockwork", "path": path})
        data = open(path, "rb").read()
        assert hashlib.sha256(data).hexdigest() == r["sha256"] and len(data) == r["bytes"], r
        assert r["warnings"] == [], r["warnings"]
        paths = {f["path"] if isinstance(f, dict) else f for f in r["files"]}
        for f in ("package.toml", "README.md", "scripts/main.lua", "scripts/movement.lua", "prefabs/clock.prefab.json",
                  "scenes/clock.scene.json", "sounds/tick.wav", "sounds/strike.wav", "textures/dial.png"):
            assert "/" + f in paths, (f, sorted(paths))
        again = m.call("call", engine=out["author"], method="bundle.export", params={"id": "clockwork"})
        assert again["sha256"] == r["sha256"], "export is reproducible"
        info = m.call("call", engine=out["author"], method="bundle.info", params={"id": "clockwork"})
        assert "Clockwork" in json.dumps(info.get("readme")), info.keys()
        out["sha"], out["url"] = r["sha256"], f"{base}/clockwork.gvpk"
        print(f"       {len(data)} bytes ({r['raw_bytes']} raw), sha256 {r['sha256'][:16]}…", flush=True)
        m.call("engine_stop", engine=out["author"])

    def use(eid, label):
        r = run(m, eid, use_program(out["url"], out["sha"]))["result"]
        assert r["download"]["status"] == "installed" and r["download"]["sha256"] == out["sha"], r["download"]
        assert not r["errors"], (label, r["errors"])
        s = r["state"]
        assert r["keeper"].get("winds", 0) >= 1, (label, r["keeper"])
        assert s["winds"] >= 3 and s["running"] is True and s["speed"] == 8 and s["strikes"] >= 4, (label, s)
        assert "set_speed" in r["bad_speed"] and "0.5..12" in r["bad_speed"], r["bad_speed"]
        return r

    @step("engine B (native nogpu) downloads it; a keeper package and the agent drive it through its api")
    def native():
        eid = launch(m, a, "nogpu")
        out["native"] = use(eid, "native")
        print(f"       native: tick {out['native']['tick']} hash {out['native']['hash']} state {json.dumps(out['native']['state'], sort_keys=True)}"
              f" keeper winds {out['native']['keeper'].get('winds')}", flush=True)
        out["native_eid"] = eid

    if a.no_node:
        SKIPPED.append("node")
    else:
        @step("engine C (wasm under node) downloads it with fetch and reaches the same state hash")
        def node():
            eid = launch(m, a, "node")
            r = use(eid, "node")
            assert (r["tick"], r["hash"], r["state"]) == (out["native"]["tick"], out["native"]["hash"], out["native"]["state"]), \
                f"node {r['tick']} {r['hash']} {r['state']} != native {out['native']['tick']} {out['native']['hash']} {out['native']['state']}"
            m.call("engine_stop", engine=eid)

    @step("refusals say why: wrong sha256, missing file, a bundle that would replace core")
    def refusals():
        eid = out["native_eid"]
        e = m.expect_error("call", engine=eid, method="bundle.download", params={"url": out["url"], "sha256": "0" * 64, "replace": True})
        assert e["data"].get("check") == "sha256" and e["data"].get("hint"), e
        e = m.expect_error("call", engine=eid, method="bundle.download", params={"url": f"{base}/nope.gvpk"})
        assert e["data"].get("status") == 404 and e["data"].get("hint"), e
        e = m.expect_error("call", engine=eid, method="bundle.new", params={"id": "core"})
        assert e["code"] in (BAD_STATE, INVALID_PARAMS) and e["data"].get("hint"), e
        st = m.call("call", engine=eid, method="script.call", params={"package": "clockwork", "function": "state", "args": [m.call(
            "call", engine=eid, method="script.call", params={"package": "clockwork", "function": "find"})["result"][0]]})
        assert st["result"]["capacity"] == 12, st
        m.call("engine_stop", engine=eid)

    @step("engine D boots with --bundle=<url> --scene=clockwork:/scenes/clock.scene.json")
    def boot():
        eid = launch(m, a, "nogpu", args=[f"--bundle={out['url']}#sha256={out['sha']}", "--scene=clockwork:/scenes/clock.scene.json"])
        r = run(m, eid, '''
local id = script.call{package = "clockwork", ["function"] = "find"}.result[1]
gv.step(120)
return {state = script.call{package = "clockwork", ["function"] = "state", args = {id}}.result,
        mods = world.resource{name = "script.Mods"}.mods, tick = gv.tick()}''')["result"]
        assert any(x["package"] == "clockwork" and x["enabled"] for x in r["mods"]), r["mods"]
        assert r["state"]["running"] and r["state"]["beats"] > 0 and r["state"]["wound"] < 6, r["state"]
        m.call("engine_stop", engine=eid)

    if a.web:
        @step("the browser build downloads it cross-origin (?bundle=) in headless Chrome")
        def web():
            eid = launch(m, a, "web", args=[f"--bundle={out['url']}#sha256={out['sha']}", "--scene=clockwork:/scenes/clock.scene.json"])
            r = m.call("call", engine=eid, method="bundle.list", params={})
            assert any(b["id"] == "clockwork" and not b["draft"] for b in r["bundles"]), r
            m.call("engine_stop", engine=eid)

    gets = [x for x in Handler.log if x.startswith("GET /clockwork.gvpk")]
    assert len(gets) >= 2, Handler.log


if __name__ == "__main__":
    main()
