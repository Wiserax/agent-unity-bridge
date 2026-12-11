"""Drives both tools the way an agent does and records what enters the model's context.

Agent-Unity Bridge: one shell command per step. Request = the command line as typed, response = what it prints.
unity-mcp: one MCP tools/call (or resources/read) per step over stdio. Request = tool name + JSON arguments,
response = the text content of the result (an inline image is recorded apart, see METHOD.md).

Absolute paths in requests and responses are rewritten to a fixed placeholder before counting, for both tools,
so the counts do not depend on where the project lives.
"""
import base64
import json
import os
import shlex
import subprocess
import time
from dataclasses import dataclass, field, asdict
from pathlib import Path

import config
from mcp_client import McpStdioClient, server_command, server_env
from tokens import count

PLACEHOLDER = "/path/to/BenchProject"


def scrub(text):
    if not text:
        return text or ""
    text = text.replace(str(config.PROJECT), PLACEHOLDER)
    text = text.replace(str(config.PROJECT.resolve()), PLACEHOLDER)
    home = str(Path.home())
    return text.replace(home, "~")


@dataclass
class Step:
    tool: str
    action: str
    request: str
    response: str
    seconds: float
    ok: bool = True
    image_bytes: int = 0
    image_size: str = ""
    req_tokens: int = 0
    resp_tokens: int = 0

    def __post_init__(self):
        self.request = scrub(self.request)
        self.response = scrub(self.response)
        self.req_tokens = count(self.request)
        self.resp_tokens = count(self.response)

    def as_dict(self):
        return asdict(self)


class Bridge:
    name = "unity-bridge"

    def __init__(self):
        self.env = dict(os.environ, UNITY_BRIDGE_PROJECT=str(config.PROJECT), UNITY_BRIDGE_CLIENT="bench",
                        UNITY_BRIDGE_AUTO_RESTART="0")

    def __call__(self, *args, timeout=900, check=True):
        cmd = [config.BRIDGE, *args]
        typed = "unity-bridge " + " ".join(shlex.quote(a) for a in args)
        t0 = time.perf_counter()
        p = subprocess.run(cmd, capture_output=True, text=True, env=self.env, timeout=timeout)
        secs = time.perf_counter() - t0
        out = p.stdout + (("\n" + p.stderr) if p.stderr.strip() else "")
        # Exit 1 is an answer too (compile errors found, a test failed); the task's own check decides success.
        step = Step(self.name, args[0], typed, out.strip(), secs, ok=(p.returncode in (0, 1)))
        if check and p.returncode not in (0, 1):
            raise RuntimeError(f"bridge {typed} -> {p.returncode}: {out[-800:]}")
        return step


class Mcp:
    name = "unity-mcp"

    def __init__(self, log_path=None):
        self.log_path = log_path
        self.client = None
        self.init_result = None

    def start(self):
        self.client = McpStdioClient(server_command(config.MCP_VERSION), env=server_env(),
                                     cwd=str(config.PROJECT), stderr_path=self.log_path)
        t0 = time.perf_counter()
        self.client.start()
        self.init_result, _ = self.client.initialize()
        return time.perf_counter() - t0

    def close(self):
        if self.client:
            self.client.close()
            self.client = None

    @staticmethod
    def _text(result):
        texts, img_bytes, img_size = [], 0, ""
        for item in result.get("content", []) or []:
            if item.get("type") == "text":
                texts.append(item.get("text", ""))
            elif item.get("type") == "image":
                raw = base64.b64decode(item.get("data", ""))
                img_bytes += len(item.get("data", ""))
                if raw[:8] == b"\x89PNG\r\n\x1a\n":
                    w = int.from_bytes(raw[16:20], "big")
                    h = int.from_bytes(raw[20:24], "big")
                    img_size = f"{w}x{h}"
        if not texts and result.get("structuredContent") is not None:
            texts.append(json.dumps(result["structuredContent"]))
        return "\n".join(texts), img_bytes, img_size

    def __call__(self, tool, timeout=900, **arguments):
        typed = json.dumps({"name": tool, "arguments": arguments})
        resp, secs = self.client.call(tool, arguments, timeout=timeout)
        if "error" in resp:
            text, ok, ib, isz = json.dumps(resp["error"]), False, 0, ""
        else:
            res = resp["result"]
            text, ib, isz = self._text(res)
            ok = not res.get("isError", False) and '"success": false' not in text and '"success":false' not in text
        return Step(self.name, tool + (":" + arguments["action"] if "action" in arguments else ""), typed, text, secs,
                    ok=ok, image_bytes=ib, image_size=isz)

    def read(self, uri, timeout=300):
        typed = json.dumps({"uri": uri})
        resp, secs = self.client.request("resources/read", {"uri": uri}, timeout=timeout)
        if "error" in resp:
            return Step(self.name, "resources/read", typed, json.dumps(resp["error"]), secs, ok=False)
        text = "\n".join(c.get("text", "") for c in resp["result"].get("contents", []))
        return Step(self.name, "resources/read", typed, text, secs)


def instance_id(step):
    """The first instance id in a find_gameobjects answer."""
    try:
        data = json.loads(step.response)
    except ValueError:
        return None
    d = data.get("data", data) if isinstance(data, dict) else {}
    ids = d.get("instanceIDs") or d.get("instance_ids") or d.get("ids") or []
    if not ids and isinstance(d.get("results"), list):
        ids = [r.get("instanceID") or r.get("instance_id") or r.get("id") for r in d["results"]]
    ids = [i for i in ids if i is not None]
    return ids[0] if ids else None
