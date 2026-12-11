"""A minimal MCP client over stdio (newline-delimited JSON-RPC 2.0), as an agent harness speaks it.

No LLM is involved: the harness sends initialize, notifications/initialized, tools/list and tools/call
exactly as a client would, and records the bytes that would enter a model's context.
"""
import json
import os
import queue
import subprocess
import threading
import time

PROTOCOL_VERSION = "2025-06-18"


class McpStdioClient:
    def __init__(self, cmd, env=None, cwd=None, stderr_path=None):
        self.cmd = cmd
        self.env = env
        self.cwd = cwd
        self.stderr_path = stderr_path
        self.proc = None
        self.next_id = 1
        self.lines = queue.Queue()

    def start(self):
        err = open(self.stderr_path, "ab") if self.stderr_path else subprocess.DEVNULL
        self.proc = subprocess.Popen(self.cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err,
                                     env=self.env, cwd=self.cwd, bufsize=0)
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        for line in self.proc.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def _send(self, obj):
        data = (json.dumps(obj) + "\n").encode()
        self.proc.stdin.write(data)
        self.proc.stdin.flush()
        return data

    def notify(self, method, params=None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)

    def request(self, method, params=None, timeout=600):
        """Returns (response dict, seconds). Server-initiated requests and notifications are skipped
        (a ping or roots/list request is answered so the server never waits on us)."""
        rid = self.next_id
        self.next_id += 1
        msg = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            msg["params"] = params
        t0 = time.perf_counter()
        self._send(msg)
        deadline = t0 + timeout
        while True:
            left = deadline - time.perf_counter()
            if left <= 0:
                raise TimeoutError(f"{method} timed out after {timeout}s")
            line = self.lines.get(timeout=left)
            if line is None:
                raise RuntimeError("server closed stdout")
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if d.get("id") == rid and ("result" in d or "error" in d):
                return d, time.perf_counter() - t0
            if "method" in d and "id" in d:  # server -> client request
                result = {"roots": []} if d["method"] == "roots/list" else {}
                self._send({"jsonrpc": "2.0", "id": d["id"], "result": result})

    def initialize(self):
        resp, secs = self.request("initialize", {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "bench-client", "version": "1.0"},
        })
        self.notify("notifications/initialized")
        return resp, secs

    def call(self, name, arguments, timeout=600):
        return self.request("tools/call", {"name": name, "arguments": arguments}, timeout=timeout)

    def close(self):
        if not self.proc:
            return
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()


def server_command(version):
    """The launch line MCP for Unity writes into a client config (stdio): uvx --from mcpforunityserver==V mcp-for-unity."""
    return ["uvx", "--from", f"mcpforunityserver=={version}", "mcp-for-unity", "--transport", "stdio"]


def server_env():
    env = dict(os.environ)
    # Telemetry is on by default in the server; switched off here so the benchmark sends nothing out.
    env["DISABLE_TELEMETRY"] = "1"
    return env
