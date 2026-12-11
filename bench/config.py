"""Paths and versions for the benchmark. Override with environment variables; nothing here is machine specific."""
import os
import shutil
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
# The scratch Unity project both tools are installed in (see METHOD.md, "Project").
PROJECT = Path(os.environ.get("BENCH_PROJECT", str(Path.home() / "bench-unity" / "BenchProject"))).expanduser()
BRIDGE = os.environ.get("BENCH_BRIDGE") or shutil.which("unity-bridge") or "unity-bridge"
MCP_VERSION = os.environ.get("BENCH_MCP_VERSION", "10.3.0")
RUNS = int(os.environ.get("BENCH_RUNS", "10"))
WARMUP = int(os.environ.get("BENCH_WARMUP", "2"))
