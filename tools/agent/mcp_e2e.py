#!/usr/bin/env python3
"""Scripted agent session against the real gv-mcp binary and the echo engine
(crates/gv_control/examples/echo_engine.rs). Run through `cargo xtask test mcp`, or by hand:

  python3 tools/agent/mcp_e2e.py --gv-mcp target/debug/gv-mcp \
      --engine target/debug/examples/echo_engine \
      --node-engine target/wasm32-unknown-emscripten/debug/examples/echo_engine.js [--no-web]

Covers: engine_launch (nogpu, failing binary, web in headless Chrome), engine_attach (an engine
started by hand with --control=auto, and a wasm build under node), discover, call, structured
errors, batch (atomic rollback), step + replay determinism, native == wasm hashes, deferred
replies, screenshots, logs (engine ring, cursor, bridge buffer, crash fallback), engine_list,
engine_stop, crash detection, shutdown, MCP round-trip latency, the bridge token in no process
argv, and that a SIGKILLed gv-mcp leaves no node engine, dev server or Chrome behind. Python
stdlib only.
"""
import argparse
import os
import signal
import struct
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True  # keep tools/agent clean
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gvmcp import GvMcp, ToolError  # noqa: E402

INVALID_PARAMS, METHOD_NOT_FOUND, BAD_STATE = -32602, -32601, 1002
NO_ENGINE, UNKNOWN_ENGINE, DISCONNECTED, LAUNCH_FAILED, BAD_ARGS = -32010, -32011, -32012, -32014, -32015

PASSED = []


def step(name):
    def deco(fn):
        def run(*a, **k):
            t0 = time.monotonic()
            r = fn(*a, **k)
            PASSED.append((name, time.monotonic() - t0))
            print(f"  ok  {name} ({time.monotonic() - t0:.2f} s)", flush=True)
            return r
        return run
    return deco


def png_size(data):
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    return struct.unpack(">II", data[16:24])


def wait_exit(proc, timeout):
    try:
        return proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        return None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--gv-mcp", required=True)
    ap.add_argument("--engine", required=True, help="native echo_engine binary")
    ap.add_argument("--node-engine", help="echo_engine.js (wasm32-unknown-emscripten build) to run under node")
    ap.add_argument("--root", default=os.getcwd(), help="project root (cargo xtask web runs there)")
    ap.add_argument("--no-web", action="store_true", help="skip engine_launch {mode: web}")
    a = ap.parse_args()

    work = tempfile.mkdtemp(prefix="gv-mcp-e2e-")
    state = os.path.join(work, ".gravivarg")  # engines started in `work` with --control=auto find it
    env = dict(os.environ)
    env["GV_ENGINE_BIN"] = os.path.abspath(a.engine)
    env["GV_WEB_XTASK_ARGS"] = "--package gv_control --example echo_engine"
    stderr = open(os.path.join(work, "gv-mcp.stderr"), "wb")
    cmd = [os.path.abspath(a.gv_mcp), "--port", "0", "--root", os.path.abspath(a.root), "--state", state]
    print(f"gv-mcp e2e (state in {state})", flush=True)
    m = GvMcp(cmd, env=env, stderr=stderr)
    extra = []
    try:
        session(m, a, work, state, extra)
    except Exception:
        tail = open(os.path.join(work, "gv-mcp.stderr"), errors="replace").read()[-3000:]
        print("--- gv-mcp stderr (tail) ---\n" + tail, file=sys.stderr)
        raise
    finally:
        for p in extra:
            if p.poll() is None:
                p.kill()
        m.close()
    total = sum(t for _, t in PASSED)
    print(f"mcp e2e: {len(PASSED)} checks passed in {total:.1f} s")


def session(m, a, work, state, extra):
    @step("initialize, instructions, tool schemas")
    def init():
        m.initialize()
        assert m.server_info["name"] == "gv-mcp"
        lines = m.instructions.strip().splitlines()
        assert 8 <= len(lines) <= 20, len(lines)
        assert set(m.tools) == {"engine_launch", "engine_attach", "engine_list", "engine_stop", "discover",
                                "call", "batch", "step", "screenshot", "logs", "run"}, sorted(m.tools)
        for t in m.tools.values():
            assert t["inputSchema"].get("additionalProperties") is False, t["name"]
        assert os.path.isfile(os.path.join(state, "bridge.json"))
    init()

    @step("no engine yet -> structured error")
    def no_engine():
        e = m.expect_error("call", method="sim.status")
        assert e["code"] == NO_ENGINE and "engine_launch" in e["data"]["hint"], e
    no_engine()

    @step("engine_launch nogpu (prebuilt echo engine, starts paused)")
    def launch():
        r = m.call("engine_launch", mode="nogpu", timeout_s=60)
        assert r["engine"]["id"] == "e1" and r["engine"]["state"] == "connected", r
        assert r["status"]["paused"] is True and r["status"]["tick"] == 0, r
        assert m.call("call", method="echo.mode")["mode"] == "nogpu"
    launch()

    @step("step 120 from a fresh start (reference hash)")
    def fresh():
        r = m.call("step", ticks=120, hash=True)
        assert r["tick"] == 120 and r["ticks_run"] == 120, r
        return r["hash"]
    h_fresh = fresh()

    @step("discover summary and group schemas")
    def discover():
        d = m.call("discover")
        names = {x["name"] for x in d["methods"]}
        assert {"sim.step", "test.later", "render.screenshot", "control.quit"} <= names, names
        g = m.call("discover", group="test")
        later = next(x for x in g["methods"] if x["name"] == "test.later")
        assert later["deferred"] is True and "frames" in str(later["params"]), later
    discover()

    @step("call + structured engine errors")
    def calls():
        v = {"a": [1, 2.5, None], "b": "x"}
        assert m.call("call", method="test.echo", params={"value": v})["value"] == v
        e = m.expect_error("call", method="test.later", params={"frames": 0})
        assert e["code"] == INVALID_PARAMS and e["data"]["hint"], e
        e = m.expect_error("call", method="test.ech0")
        assert e["code"] == METHOD_NOT_FOUND and "test.echo" in e["data"]["similar"], e
        e = m.expect_error("call", method="sim.status", params=[1])
        assert e["code"] == BAD_ARGS, e
        e = m.expect_error("call", method="sim.status", engine="e42")
        assert e["code"] == UNKNOWN_ENGINE, e
    calls()

    @step("batch + atomic rollback")
    def batch():
        r = m.call("batch", calls=[
            {"method": "entity.spawn", "params": {"name": "spinner", "components": {
                "core.Transform2D": {"pos": [0.0, 0.0], "rot": 0.0}, "echo.Spin": {"speed": 2.0}}}},
            {"method": "world.stats"}])
        assert r["failed"] == 0 and r["results"][1]["result"]["entities"] == 4, r  # 3 built-in spinners + 1
        try:
            m.call("batch", atomic=True, calls=[
                {"method": "entity.spawn", "params": {"name": "ghost", "components": {}}},
                {"method": "entity.get", "params": {"entity": "77v7"}}])
            raise AssertionError("atomic batch should fail")
        except ToolError as e:
            assert e.payload["rolled_back"] is True, e.payload
        assert m.call("call", method="world.stats")["entities"] == 4, "atomic batch rolled back"
    batch()

    @step("snapshot replay is deterministic")
    def replay():
        m.call("call", method="snapshot.save", params={"slot": "s"})
        h1 = m.call("step", ticks=60, hash=True)["hash"]
        m.call("call", method="snapshot.load", params={"slot": "s"})
        h2 = m.call("step", ticks=60, hash=True)["hash"]
        assert h1 == h2, (h1, h2)
    replay()

    @step("deferred replies (test.later) and deferred errors")
    def deferred():
        r = m.call("call", method="test.later", params={"frames": 5, "value": "later"})
        assert r["value"] == "later", r
        e = m.expect_error("call", method="test.later", params={"frames": 2, "fail": True})
        assert e["code"] == BAD_STATE and "fail" in e["data"]["hint"], e
    deferred()

    @step("screenshot -> image content + saved PNG")
    def shot():
        png, cap = m.screenshot(width=96, height=54)
        assert png_size(png) == (96, 54)
        path = os.path.join(a.root, cap["path"]) if not os.path.isabs(cap["path"]) else cap["path"]
        assert os.path.isfile(path) and path.startswith(os.path.join(state, "shots")), cap
        assert cap["tick"] >= 0 and cap["engine"] == "e1", cap
    shot()

    @step("logs: level/target filters, cursor, bridge buffer")
    def logs():
        m.call("call", method="test.spam", params={"count": 40, "level": "warn"})
        l1 = m.call("logs", level="warn", target="echo", limit=1000)
        spam = [x for x in l1["lines"] if "spam" in x]
        assert len(spam) >= 40 and all(" WARN echo: " in x for x in spam), l1["lines"][:3]
        l2 = m.call("logs", level="warn", target="echo", after=l1["cursor"])
        assert l2["lines"] == [], l2
        deadline = time.monotonic() + 5
        while True:
            b = m.call("logs", source="bridge", level="warn", target="echo", limit=1000)
            if sum("spam" in x for x in b["lines"]) >= 40:
                break
            assert time.monotonic() < deadline, b
            time.sleep(0.05)
    logs()

    @step("engine_attach: an engine started by hand with --control=auto")
    def attach_auto():
        p = subprocess.Popen([os.path.abspath(a.engine), "--control=auto", "--mode=windowed"], cwd=work,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        extra.append(p)
        r = m.call("engine_attach", new=True, timeout_s=20)
        eid = r["engine"]["id"]
        assert eid == "e2" and r["engine"]["client_name"] == "echo-engine", r
        assert m.call("call", method="echo.mode")["mode"] == "windowed", "engine_attach makes it the default"
        assert m.call("call", method="echo.mode", engine="e1")["mode"] == "nogpu"
        s = m.call("engine_stop", engine=eid)
        assert s["quit"] is True, s
        assert wait_exit(p, 5) == 0, "control.quit made the engine exit cleanly"
    attach_auto()

    if a.node_engine:
        @step("engine_attach: wasm build under node; native == wasm hash")
        def attach_node():
            bridge = __import__("json").load(open(os.path.join(state, "bridge.json")))
            env = dict(os.environ, GV_CONTROL_TOKEN=bridge["token"])
            p = subprocess.Popen(["node", os.path.abspath(a.node_engine), f"--control={bridge['url']}/n1/paused"],
                                 env=env, cwd=work, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            extra.append(p)
            r = m.call("engine_attach", new=True, timeout_s=30)
            eid = r["engine"]["id"]
            assert r["engine"]["target"] == "web", r
            h = m.call("step", ticks=120, hash=True, engine=eid)["hash"]
            assert h == h_fresh, f"wasm {h} != native {h_fresh}"
            m.call("engine_stop", engine=eid)
            assert wait_exit(p, 5) is not None, "node engine exited after control.quit"
        attach_node()

    @step("crash: killed engine -> exited state, logs fall back to bridge + stderr")
    def crash():
        r = m.call("engine_launch", mode="nogpu", args=["--paused"], timeout_s=60)
        eid = r["engine"]["id"]
        pid = r["engine"]["pid"]
        m.call("call", method="log.mark", params={"text": "before-the-crash"}, engine=eid)
        time.sleep(0.3)  # let the push reach the bridge
        os.kill(pid, signal.SIGKILL)
        deadline = time.monotonic() + 5
        while True:
            e = next(x for x in m.call("engine_list", status=False)["engines"] if x["id"] == eid)
            if e["state"] == "exited":
                break
            assert time.monotonic() < deadline, e
            time.sleep(0.05)
        assert "signal" in e["exit"], e
        err = m.expect_error("call", method="sim.status", engine=eid)
        assert err["code"] == DISCONNECTED, err
        lg = m.call("logs", engine=eid)
        assert lg["source"] == "bridge" and any("before-the-crash" in x for x in lg["lines"]), lg
        assert "stderr" in lg, lg
    crash()

    @step("launch failure reports exit status and log tail; bin must be a build output")
    def bad_launch():
        # engine_launch never runs an arbitrary program (an agent can be talked into anything)
        e = m.expect_error("engine_launch", mode="nogpu", bin="/usr/bin/false", timeout_s=30)
        assert e["code"] == BAD_ARGS and "build_dirs" in e["data"], e
        target = os.path.join(os.path.abspath(a.root), os.environ.get("CARGO_TARGET_DIR") or "target")
        os.makedirs(os.path.join(target, "mcp-e2e"), exist_ok=True)
        script = os.path.join(target, "mcp-e2e", f"fail-{os.getpid()}.sh")
        with open(script, "w") as f:
            f.write("#!/bin/sh\necho 'boom: cannot start' >&2\nexit 1\n")
        os.chmod(script, 0o755)
        try:
            e = m.expect_error("engine_launch", mode="nogpu", bin=script, timeout_s=30)
            assert e["code"] == LAUNCH_FAILED and "code 1" in e["message"], e
            assert any("boom" in x for x in e["data"]["log_tail"]), e
        finally:
            os.remove(script)
        for bad in (["--control=ws://elsewhere"], ["--Control_Token=x"]):
            e = m.expect_error("engine_launch", mode="nogpu", args=bad)
            assert e["code"] == BAD_ARGS, e
    bad_launch()

    if not a.no_web:
        @step("engine_launch web: wasm echo engine in headless Chrome")
        def web():
            r = m.call("engine_launch", mode="web", paused=True, timeout_s=900, timeout=1000)
            eid = r["engine"]["id"]
            assert r["engine"]["target"] == "web" and r["engine"]["state"] == "connected", r
            h = m.call("step", ticks=120, hash=True, engine=eid)["hash"]
            assert h == h_fresh, f"browser {h} != native {h_fresh}"
            png, cap = m.screenshot(engine=eid, width=64, height=36)
            assert png_size(png) == (64, 36)
            # The token is in no URL and no argv (the page takes it once from its dev server):
            # not in Chrome's command line, not in the (0600) engine log, not in the server log.
            token = __import__("json").load(open(os.path.join(state, "bridge.json")))["token"]
            e = next(x for x in m.call("engine_list")["engines"] if x["id"] == eid)
            assert "control-token" not in e["launched"]["page"], e["launched"]
            assert not [p for p, args in ps() if token in args], "the bridge token is in a process argv"
            engine_log = os.path.join(os.path.abspath(a.root), e["launched"]["log"])  # absolute stays absolute
            for path in (engine_log, os.path.join(state, "logs", f"{eid}-web.log")):
                assert os.path.exists(path), path
                assert token not in open(path, errors="replace").read(), f"bridge token in {path}"
                assert os.stat(path).st_mode & 0o077 == 0, f"{path} is {oct(os.stat(path).st_mode)}"
            s = m.call("engine_stop", engine=eid)
            assert s["stopped"] is True, s
        web()

    @step("MCP round-trip latency (200 x call sim.status)")
    def latency():
        m.call("engine_stop", all=True)
        m.call("engine_launch", mode="nogpu", timeout_s=60)
        samples = []
        for _ in range(200):
            t0 = time.perf_counter()
            m.call("call", method="sim.status")
            samples.append((time.perf_counter() - t0) * 1000)
        samples.sort()
        p50, p95 = samples[len(samples) // 2], samples[int(len(samples) * 0.95)]
        print(f"      MCP tools/call round trip: p50 {p50:.2f} ms, p95 {p95:.2f} ms, max {samples[-1]:.2f} ms")
        assert p50 < 50, p50
    latency()

    @step("engine_list + engine_stop all + clean shutdown")
    def shutdown():
        lst = m.call("engine_list")
        live = [e for e in lst["engines"] if e["state"] == "connected"]
        assert live and all("status" in e for e in live), lst
        m.call("engine_stop", all=True)
        code = m.close()
        assert code == 0, code
        assert not os.path.exists(os.path.join(state, "bridge.json")), "discovery file removed on exit"
    shutdown()

    if a.node_engine and not a.no_web:
        @step("gv-mcp SIGKILLed: its node engine, dev server and Chrome exit too (token in no argv)")
        def killed():
            state2 = os.path.join(work, "killed", ".gravivarg")
            cmd = [os.path.abspath(a.gv_mcp), "--port", "0", "--root", os.path.abspath(a.root), "--state", state2]
            m2 = GvMcp(cmd, env=dict(os.environ, GV_WEB_XTASK_ARGS="--package gv_control --example echo_engine"),
                       stderr=subprocess.DEVNULL)
            try:
                m2.initialize()
                node = m2.call("engine_launch", mode="node", bin=os.path.abspath(a.node_engine), timeout_s=60)["engine"]
                m2.call("engine_launch", mode="web", paused=True, timeout_s=900, timeout=1000)
                token = __import__("json").load(open(os.path.join(state2, "bridge.json")))["token"]
                assert not [p for p, args in ps() if token in args], "the bridge token is in a process argv"
                # the dev server (cargo + xtask: --dist <state>/web/eN) and Chrome with its helpers
                # (--user-data-dir=<state>/chrome/eN) all name the state dir
                watched = [p for p, args in ps() if state2 in args and p != m2.proc.pid] + [node["pid"]]
                assert len(watched) >= 4, watched
                os.kill(m2.proc.pid, signal.SIGKILL)
                m2.proc.wait()
                deadline = time.monotonic() + 30
                while True:
                    left = [p for p in watched if alive(p)]
                    if not left:
                        break
                    assert time.monotonic() < deadline, \
                        f"30 s after gv-mcp was killed: {[x for x in ps() if x[0] in left]}"
                    time.sleep(0.25)
            finally:
                m2.close()
        killed()


def ps():
    """(pid, command line) of every process."""
    out = subprocess.run(["ps", "-axww", "-o", "pid=,args="], capture_output=True, text=True, check=True).stdout
    rows = []
    for line in out.splitlines():
        pid, _, args = line.strip().partition(" ")
        if pid.isdigit():
            rows.append((int(pid), args))
    return rows


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


if __name__ == "__main__":
    main()
