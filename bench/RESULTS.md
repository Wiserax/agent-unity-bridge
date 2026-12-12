# Benchmark results

Every number here is computed by `bench/make_charts.py` from the rows in [`results/`](results/); the method is in [METHOD.md](METHOD.md). Medians of 10 measured runs per task and tool, after two warm-ups. Tokens: `o200k_base`, request plus response. A pair within 15% counts as about equal.

## All twelve tasks

| Task | Bridge tokens | unity-mcp tokens | Tokens | Bridge seconds | unity-mcp seconds | Time | Round trips (bridge / unity-mcp) |
|---|---:|---:|---|---:|---:|---|---|
| Read editor state | 151 | 442 | bridge 2.9x fewer | 0.043 | 0.084 | bridge 2.0x faster | 1 / 1 |
| List scene hierarchy | 62 | 442 | bridge 7.1x fewer | 0.051 | 0.142 | bridge 2.8x faster | 1 / 1 |
| Find object, read component | 52 | 151 | bridge 2.9x fewer | 0.054 | 0.194 | bridge 3.6x faster | 1 / 2 |
| Set a serialized field | 87 | 69 | unity-mcp 1.3x fewer | 0.057 | 0.151 | bridge 2.6x faster | 1 / 1 |
| Add a component | 93 | 72 | unity-mcp 1.3x fewer | 0.170 | 0.178 | about equal | 1 / 1 |
| Create an object | 97 | 311 | bridge 3.2x fewer | 1.25 | 0.316 | unity-mcp 4.0x faster | 1 / 1 |
| Run a C# snippet | 61 | 68 | about equal | 1.25 | 1.71 | bridge 1.4x faster | 1 / 1 |
| Camera screenshot (file) | 95 | 122 | bridge 1.3x fewer | 0.243 | 0.321 | bridge 1.3x faster | 1 / 1 |
| Play, wait for condition, stop | 83 | 123 | bridge 1.5x fewer | 7.10 | 7.09 | about equal | 3 / 3 |
| Recompile, get errors | 67 | 171 | bridge 2.6x fewer | 5.37 | 4.55 | unity-mcp 1.2x faster | 1 / 2 |
| Read console after compile error | 84 | 65 | unity-mcp 1.3x fewer | 0.062 | 0.046 | unity-mcp 1.4x faster | 1 / 1 |
| Run EditMode tests | 136 | 372 | bridge 2.7x fewer | 3.02 | 2.49 | unity-mcp 1.2x faster | 1 / 2 |
| **All twelve** | **1,068** | **2,408** | bridge 2.3x fewer | | | | |

## Scenario

Fix a compile error, recompile, play, wait until ready, read a value, take a screenshot, stop.

| | Bridge | unity-mcp | |
|---|---:|---:|---|
| Tokens | 341 | 606 | bridge 1.8x fewer |
| Seconds | 18.23 | 19.84 | about equal |
| Round trips | 7 | 9 | |

## Fixed context

Tokens before the first action: bridge 1,148 (session rules and `--help`), 5,786 with the full manual; unity-mcp 17,606 with only the core tool group, 29,168 by default.

## Cold start

| | Median seconds |
|---|---:|
| unity-bridge: process start to first answer (status) | 0.05 |
| unity-mcp: server spawn + initialize | 1.73 |
| unity-mcp: + tools/list | 1.91 |
| unity-mcp: process start to first answer (editor/state) | 2.05 |

Sources: `results/tasks_runs.csv`, `results/scenario_runs.csv`, `results/context_live.json`, `results/coldstart.csv`.
