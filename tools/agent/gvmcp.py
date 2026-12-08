"""Minimal MCP stdio client for gv-mcp (Python standard library only).

Scripted agent sessions and end-to-end tests drive the real gv-mcp binary through it, exactly as an
MCP client (Claude Code) would: initialize -> notifications/initialized -> tools/list -> tools/call.

    from gvmcp import GvMcp, ToolError
    with GvMcp(["target/debug/gv-mcp", "--port", "0"]) as m:
        m.call("engine_launch", mode="nogpu")
        print(m.call("step", ticks=60, hash=True))

Tool results are JSON text; `call` parses them and raises ToolError (carrying the engine's
structured error {code, message, data: {hint}}) when the tool reports isError.
"""
import base64
import json
import queue
import subprocess
import threading
import time

PROTOCOL_VERSION = "2025-06-18"


class McpError(Exception):
    """A JSON-RPC protocol error (bad tool arguments, unknown tool, server crash)."""

    def __init__(self, error):
        super().__init__(json.dumps(error)[:500])
        self.error = error


class ToolError(Exception):
    """A tool returned isError; `.error` is the structured error (or the whole payload)."""

    def __init__(self, tool, payload):
        err = payload.get("error", payload) if isinstance(payload, dict) else payload
        super().__init__(f"{tool}: {json.dumps(err)[:600]}")
        self.tool = tool
        self.payload = payload
        self.error = err

    @property
    def code(self):
        return self.error.get("code") if isinstance(self.error, dict) else None


class GvMcp:
    def __init__(self, cmd, cwd=None, env=None, stderr=None, timeout=300.0):
        self.timeout = timeout
        self.reply_bytes = 0  # bytes of replies so far (what an agent reads; a token proxy)
        self.proc = subprocess.Popen(
            cmd, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=stderr if stderr is not None else subprocess.DEVNULL)
        self._lines = queue.Queue()
        self._next = 0
        self.notifications = []
        threading.Thread(target=self._pump, daemon=True).start()
        self.server_info = None
        self.instructions = None
        self.tools = {}

    def _pump(self):
        for raw in self.proc.stdout:
            self._lines.put(raw)
        self._lines.put(None)

    def __enter__(self):
        self.initialize()
        return self

    def __exit__(self, *exc):
        self.close()

    def send(self, msg):
        self.proc.stdin.write((json.dumps(msg) + "\n").encode())
        self.proc.stdin.flush()

    def request(self, method, params=None, timeout=None):
        self._next += 1
        rid = self._next
        msg = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            msg["params"] = params
        self.send(msg)
        deadline = time.monotonic() + (timeout or self.timeout)
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError(f"no reply to {method} within {timeout or self.timeout} s")
            try:
                raw = self._lines.get(timeout=left)
            except queue.Empty:
                continue
            if raw is None:
                raise McpError({"message": f"gv-mcp exited (code {self.proc.poll()}) during {method}"})
            m = json.loads(raw)  # stdout must carry nothing but JSON-RPC
            if m.get("id") == rid:
                self.reply_bytes += len(raw)
                if "error" in m:
                    raise McpError(m["error"])
                return m.get("result")
            self.notifications.append(m)

    def initialize(self):
        r = self.request("initialize", {"protocolVersion": PROTOCOL_VERSION, "capabilities": {},
                                        "clientInfo": {"name": "gvmcp.py", "version": "1"}})
        self.server_info = r.get("serverInfo")
        self.instructions = r.get("instructions")
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        self.tools = {t["name"]: t for t in self.request("tools/list", {})["tools"]}
        return r

    def tool(self, name, timeout=None, **args):
        """-> (is_error, parsed first text block, content blocks)"""
        r = self.request("tools/call", {"name": name, "arguments": args}, timeout=timeout)
        content = r.get("content", [])
        text = next((c["text"] for c in content if c.get("type") == "text"), "null")
        try:
            payload = json.loads(text)
        except ValueError:
            payload = text
        return bool(r.get("isError")), payload, content

    def call(self, name, timeout=None, **args):
        is_err, payload, _ = self.tool(name, timeout=timeout, **args)
        if is_err:
            raise ToolError(name, payload)
        return payload

    def expect_error(self, name, timeout=None, **args):
        is_err, payload, _ = self.tool(name, timeout=timeout, **args)
        if not is_err:
            raise AssertionError(f"{name} {args} should have failed: {json.dumps(payload)[:300]}")
        return payload.get("error", payload) if isinstance(payload, dict) else payload

    def screenshot(self, **args):
        """-> (png bytes, caption dict)"""
        is_err, caption, content = self.tool("screenshot", **args)
        if is_err:
            raise ToolError("screenshot", caption)
        img = next(c for c in content if c.get("type") == "image")
        return base64.b64decode(img["data"]), caption

    def close(self, timeout=10):
        if self.proc.poll() is None:
            try:
                self.proc.stdin.close()
            except OSError:
                pass
            try:
                self.proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        return self.proc.returncode
