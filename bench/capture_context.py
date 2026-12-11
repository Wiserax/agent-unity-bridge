"""Fixed context cost: what an agent carries before its first Unity action.

unity-mcp: the server instructions from initialize plus every tool definition from tools/list
(name, description, input schema), as an MCP client hands them to the model. Captured with the default
tool groups, and again with the groups our task list needs (testing, scripting_ext) switched on.
Agent-Unity Bridge: the session-start rules (`unity-bridge hook remind`) and `unity-bridge --help`,
and an upper bound that adds the whole command manual (docs/COMMANDS.md).

usage: python capture_context.py [--live]   (--live: the editor is open and connected; the tag goes in the rows)
"""
import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from mcp_client import McpStdioClient, server_command, server_env  # noqa: E402
from tokens import ENCODING, count  # noqa: E402
import config  # noqa: E402

RAW = HERE / "results" / "raw"


def tool_defs(tools):
    # The fields a client turns into the model's tool definitions.
    return [{"name": t["name"], "description": t.get("description", ""), "input_schema": t.get("inputSchema", {})}
            for t in tools]


def mcp_context(tag):
    RAW.mkdir(parents=True, exist_ok=True)
    c = McpStdioClient(server_command(config.MCP_VERSION), env=server_env(), stderr_path=str(RAW / f"mcp_server_{tag}.log"))
    c.start()
    rows = []
    try:
        init, _ = c.initialize()
        instructions = init["result"].get("instructions", "") or ""
        server_info = init["result"].get("serverInfo", {})
        listed, _ = c.request("tools/list")
        tools = listed["result"]["tools"]
        res, _ = c.request("resources/list")
        tmpl, _ = c.request("resources/templates/list")
        (RAW / f"mcp_initialize_{tag}.json").write_text(json.dumps(init, indent=1))
        (RAW / f"mcp_tools_list_default_{tag}.json").write_text(json.dumps(listed, indent=1))
        (RAW / f"mcp_resources_list_{tag}.json").write_text(json.dumps({"resources": res, "templates": tmpl}, indent=1))
        defs = json.dumps(tool_defs(tools))
        rows.append(dict(tool="unity-mcp", variant=f"default tool groups ({len(tools)} tools)", part="tool definitions", tokens=count(defs), bytes=len(defs.encode()), tag=tag))
        rows.append(dict(tool="unity-mcp", variant=f"default tool groups ({len(tools)} tools)", part="server instructions", tokens=count(instructions), bytes=len(instructions.encode()), tag=tag))
        resources_text = json.dumps(res.get("result", {})) + json.dumps(tmpl.get("result", {}))
        extra = dict(server=server_info, tools_default=[t["name"] for t in tools],
                     resources_tokens_not_counted=count(resources_text))
        # The smallest set: only the core group (every optional group switched off).
        for g in ("docs", "vfx", "animation", "ui", "probuilder", "profiling", "asset_gen", "testing", "scripting_ext"):
            c.call("manage_tools", {"action": "deactivate", "group": g})
        listed0, _ = c.request("tools/list")
        tools0 = listed0["result"]["tools"]
        (RAW / f"mcp_tools_list_core_{tag}.json").write_text(json.dumps(listed0, indent=1))
        defs0 = json.dumps(tool_defs(tools0))
        v0 = f"core group only ({len(tools0)} tools)"
        rows.append(dict(tool="unity-mcp", variant=v0, part="tool definitions", tokens=count(defs0), bytes=len(defs0.encode()), tag=tag))
        rows.append(dict(tool="unity-mcp", variant=v0, part="server instructions", tokens=count(instructions), bytes=len(instructions.encode()), tag=tag))
        extra["tools_core"] = [t["name"] for t in tools0]
        # The groups our task list needs on top of core: testing (run_tests) and scripting_ext (execute_code).
        for g in ("testing", "scripting_ext"):
            c.call("manage_tools", {"action": "activate", "group": g})
        listed2, _ = c.request("tools/list")
        tools2 = listed2["result"]["tools"]
        (RAW / f"mcp_tools_list_tasks_{tag}.json").write_text(json.dumps(listed2, indent=1))
        defs2 = json.dumps(tool_defs(tools2))
        v2 = f"core + testing, scripting_ext groups ({len(tools2)} tools)"
        rows.append(dict(tool="unity-mcp", variant=v2, part="tool definitions", tokens=count(defs2), bytes=len(defs2.encode()), tag=tag))
        rows.append(dict(tool="unity-mcp", variant=v2, part="server instructions", tokens=count(instructions), bytes=len(instructions.encode()), tag=tag))
        extra["tools_tasks"] = [t["name"] for t in tools2]
        # Every group on: the ceiling.
        groups, _ = c.call("manage_tools", {"action": "list_groups"})
        (RAW / f"mcp_groups_{tag}.json").write_text(json.dumps(groups, indent=1))
        for g in ("docs", "vfx", "animation", "ui", "probuilder", "profiling", "asset_gen"):
            c.call("manage_tools", {"action": "activate", "group": g})
        listed3, _ = c.request("tools/list")
        tools3 = listed3["result"]["tools"]
        (RAW / f"mcp_tools_list_all_{tag}.json").write_text(json.dumps(listed3, indent=1))
        defs3 = json.dumps(tool_defs(tools3))
        v3 = f"all groups ({len(tools3)} tools)"
        rows.append(dict(tool="unity-mcp", variant=v3, part="tool definitions", tokens=count(defs3), bytes=len(defs3.encode()), tag=tag))
        rows.append(dict(tool="unity-mcp", variant=v3, part="server instructions", tokens=count(instructions), bytes=len(instructions.encode()), tag=tag))
        extra["tools_all"] = [t["name"] for t in tools3]
        per_tool = [dict(name=t["name"], tokens=count(json.dumps(tool_defs([t])[0]))) for t in tools3]
        extra["per_tool_tokens"] = sorted(per_tool, key=lambda r: -r["tokens"])
    finally:
        c.close()
    return rows, extra


def bridge_context(tag):
    env = dict(os.environ, UNITY_BRIDGE_PROJECT=str(config.PROJECT))
    remind = subprocess.run([config.BRIDGE, "hook", "remind"], input='{"cwd": "%s"}' % config.PROJECT,
                            capture_output=True, text=True, env=env).stdout
    helptext = subprocess.run([config.BRIDGE, "--help"], capture_output=True, text=True, env=env).stdout
    manual = (config.REPO / "docs" / "COMMANDS.md").read_text()
    (RAW / "bridge_hook_remind.txt").write_text(remind)
    (RAW / "bridge_help.txt").write_text(helptext)
    rows = []
    for variant, parts in (("rules + --help", [("session rules (hook remind)", remind), ("unity-bridge --help", helptext)]),
                           ("rules + --help + full manual", [("session rules (hook remind)", remind), ("unity-bridge --help", helptext), ("docs/COMMANDS.md", manual)])):
        for part, text in parts:
            rows.append(dict(tool="unity-bridge", variant=variant, part=part, tokens=count(text), bytes=len(text.encode()), tag=tag))
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--live", action="store_true", help="the editor is connected")
    a = ap.parse_args()
    tag = "live" if a.live else "offline"
    mrows, extra = mcp_context(tag)
    brows = bridge_context(tag)
    out = HERE / "results" / f"context_{tag}.json"
    out.write_text(json.dumps(dict(tokenizer=ENCODING, rows=mrows + brows, mcp=extra), indent=1))
    for r in mrows + brows:
        print(f"{r['tool']:13} {r['variant']:42} {r['part']:30} {r['tokens']:7}")
    print("wrote", out)


if __name__ == "__main__":
    main()
