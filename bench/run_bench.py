"""Runs every task, the cold starts and the scenario through both tools. Needs the benchmark editor open
with both packages (see METHOD.md). Writes results/*.csv and results/transcripts/*.json.

usage: python run_bench.py [--runs N] [--warmup N] [--only task,task] [--skip-cold] [--skip-scenario]
"""
import argparse
import csv
import json
import platform
import statistics
import subprocess
import time
from pathlib import Path

import config
import tasks as T
from harness import Bridge, Mcp, Step
from tokens import ENCODING

HERE = Path(__file__).resolve().parent
RES = HERE / "results"
TRANS = RES / "transcripts"
FIELDS = ["tool", "task", "run", "warmup", "round_trips", "req_tokens", "resp_tokens", "total_tokens", "seconds",
          "ok", "image_bytes", "image_size"]


def row(tool, task, run, warmup, steps, secs, expect=None):
    import re
    ok = all(s.ok for s in steps)
    if expect:
        ok = ok and re.search(expect, "\n".join(s.response for s in steps)) is not None
    return dict(tool=tool, task=task, run=run, warmup=int(warmup), round_trips=len(steps),
                req_tokens=sum(s.req_tokens for s in steps), resp_tokens=sum(s.resp_tokens for s in steps),
                total_tokens=sum(s.req_tokens + s.resp_tokens for s in steps), seconds=round(secs, 4),
                ok=int(ok), image_bytes=sum(s.image_bytes for s in steps),
                image_size=";".join(s.image_size for s in steps if s.image_size))


def save_transcript(name, steps):
    TRANS.mkdir(parents=True, exist_ok=True)
    (TRANS / f"{name}.json").write_text(json.dumps([s.as_dict() for s in steps], indent=1))


def run_task(task, b, m, runs, warmup, out):
    T.CAPTURES.mkdir(parents=True, exist_ok=True)
    if task.get("setup_once"):
        task["setup_once"](b)
    try:
        for i in range(warmup + runs):
            order = [("unity-bridge", task["bridge"], b), ("unity-mcp", task["mcp"], m)]
            if i % 2:
                order.reverse()
            for tool, fn, handle in order:
                if task.get("setup"):
                    task["setup"](b)
                t0 = time.perf_counter()
                try:
                    steps = fn(handle)
                except Exception as e:  # recorded, not hidden
                    steps = [Step(tool, "error", "", f"harness error: {e}", 0.0, ok=False)]
                secs = time.perf_counter() - t0
                if task.get("cleanup"):
                    task["cleanup"](b)
                if task["id"] == "screenshot":
                    T.clear_mcp_shots(b)
                exp = task.get("expect", (None, None))[0 if tool == "unity-bridge" else 1]
                r = row(tool, task["id"], i - warmup, i < warmup, steps, secs, exp)
                out.writerow(r)
                if i == warmup:
                    save_transcript(f"{task['id']}__{tool}", steps)
                print(f"  {task['id']:16} {tool:13} run {i - warmup:3} {r['seconds']:7.2f}s "
                      f"{r['total_tokens']:6} tok {r['round_trips']} rt ok={r['ok']}", flush=True)
    finally:
        if task.get("cleanup_once"):
            task["cleanup_once"](b)


def cold_starts(b, runs):
    rows = []
    for i in range(runs):
        t0 = time.perf_counter()
        s = b("status")
        rows.append(dict(tool="unity-bridge", run=i, phase="process start to first answer (status)",
                         seconds=round(time.perf_counter() - t0, 4), ok=int(s.ok)))
        m = Mcp(log_path=str(RES / "raw" / "mcp_server_cold.log"))
        t0 = time.perf_counter()
        init_secs = m.start()
        t_init = time.perf_counter() - t0
        m.client.request("tools/list")
        t_list = time.perf_counter() - t0
        st = m.read("mcpforunity://editor/state")
        t_first = time.perf_counter() - t0
        m.close()
        rows.append(dict(tool="unity-mcp", run=i, phase="server spawn + initialize", seconds=round(t_init, 4), ok=1))
        rows.append(dict(tool="unity-mcp", run=i, phase="+ tools/list", seconds=round(t_list, 4), ok=1))
        rows.append(dict(tool="unity-mcp", run=i, phase="process start to first answer (editor/state)",
                         seconds=round(t_first, 4), ok=int(st.ok)))
        print(f"  cold {i}: bridge {rows[-4]['seconds']:.2f}s  mcp {t_first:.2f}s", flush=True)
    with open(RES / "coldstart.csv", "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=["tool", "run", "phase", "seconds", "ok"])
        w.writeheader()
        w.writerows(rows)


def scenario_bridge(b):
    steps = [b("console")]
    T.fix_script()  # the agent's own file edit, the same for both tools
    steps += [b("refresh"), b("play"), b("wait", "active:Ready", "--timeout", "120"), b("get", "Player", "Mover.ticks"),
              b("screenshot", str(T.CAPTURES / "scenario.png"), "--camera", "main"), b("stop")]
    return steps


def scenario_mcp(m):
    steps = [m("read_console", action="get", types=["error"])]
    T.fix_script()
    steps += [m("refresh_unity", mode="force", scope="all", compile="request", wait_for_ready=True),
              m("read_console", action="get", types=["error"]),
              m("manage_editor", action="play")]
    steps += T.poll_until(m, T.READY)
    found = m("find_gameobjects", search_term="Player")
    from harness import instance_id
    steps += [found, m.read(f"mcpforunity://scene/gameobject/{instance_id(found)}/component/Mover"),
              m("manage_camera", action="screenshot", camera="Main Camera"),
              m("manage_editor", action="stop")]
    return steps


def scenario(b, m, runs, warmup):
    with open(RES / "scenario_runs.csv", "w", newline="") as f:
        out = csv.DictWriter(f, fieldnames=FIELDS)
        out.writeheader()
        task = dict(id="scenario", bridge=scenario_bridge, mcp=scenario_mcp, expect=(r"ticks", r"ticks"),
                    setup=lambda b: (T.break_script(), b("refresh", check=False)), cleanup=T.ensure_stopped)
        run_task(task, b, m, runs, warmup, out)
        T.clear_mcp_shots(b)


def environment(m):
    def sh(cmd):
        try:
            return subprocess.run(cmd, capture_output=True, text=True, shell=True).stdout.strip()
        except Exception:
            return ""
    info = dict(
        tokenizer=ENCODING,
        machine=dict(cpus=sh("nproc"), ram_gb=round(int(sh("awk '/MemTotal/ {print $2}' /proc/meminfo") or 0) / 1048576),
                     os=f"{platform.system()} {platform.release().split('-')[0]}", python=platform.python_version(),
                     display="Xvfb, software OpenGL (no GPU)"),
        unity=(config.PROJECT / "ProjectSettings" / "ProjectVersion.txt").read_text().splitlines()[0].split(":")[1].strip(),
        bridge=dict(version=sh(f"grep -m1 '^version' {config.REPO}/cli/Cargo.toml | cut -d'\"' -f2"),
                    commit=sh(f"git -C {config.REPO} rev-parse --short HEAD")),
        unity_mcp=dict(server=(m.init_result or {}).get("result", {}).get("serverInfo"), pypi=f"mcpforunityserver=={config.MCP_VERSION}",
                       package=f"com.coplaydev.unity-mcp {config.MCP_VERSION}", transport="stdio",
                       telemetry="off (DISABLE_TELEMETRY=1)"),
        runs=config.RUNS, warmup=config.WARMUP, date=time.strftime("%Y-%m-%d"),
    )
    (RES / "env.json").write_text(json.dumps(info, indent=1))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=config.RUNS)
    ap.add_argument("--warmup", type=int, default=config.WARMUP)
    ap.add_argument("--only", default="")
    ap.add_argument("--skip-cold", action="store_true")
    ap.add_argument("--skip-scenario", action="store_true")
    ap.add_argument("--skip-tasks", action="store_true")
    a = ap.parse_args()
    RES.mkdir(exist_ok=True)
    (RES / "raw").mkdir(exist_ok=True)
    b = Bridge()
    m = Mcp(log_path=str(RES / "raw" / "mcp_server_run.log"))
    m.start()
    m.client.request("tools/list")
    for g in ("testing", "scripting_ext"):  # run_tests and execute_code are off by default
        m("manage_tools", action="activate", group=g)
    environment(m)
    try:
        if not a.skip_tasks:
            only = set(filter(None, a.only.split(",")))
            path = RES / ("tasks_runs.csv" if not only else "tasks_runs_partial.csv")
            with open(path, "w", newline="") as f:
                out = csv.DictWriter(f, fieldnames=FIELDS)
                out.writeheader()
                for task in T.TASKS:
                    if only and task["id"] not in only:
                        continue
                    run_task(task, b, m, a.runs, a.warmup, out)
                    f.flush()
            # The inline-image variant of the screenshot, unity-mcp only (the bridge always returns a path).
            with open(RES / "screenshot_inline_runs.csv", "w", newline="") as f:
                out = csv.DictWriter(f, fieldnames=FIELDS)
                out.writeheader()
                for i in range(3):
                    steps = T.m_screenshot_inline(m)
                    out.writerow(row("unity-mcp", "screenshot_inline", i, False, steps, sum(s.seconds for s in steps)))
                    if i == 0:
                        save_transcript("screenshot_inline__unity-mcp", steps)
                T.clear_mcp_shots(b)
        if not a.skip_scenario:
            scenario(b, m, a.runs, 1)
    finally:
        m.close()
    if not a.skip_cold:
        cold_starts(b, a.runs)


if __name__ == "__main__":
    main()
