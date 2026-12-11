# Benchmark method: Agent-Unity Bridge vs unity-mcp

What an AI coding agent pays, in context tokens and in waiting, to do the same Unity editor work through two tools:

- **Agent-Unity Bridge** (this repository): a CLI the agent calls from its shell.
- **[unity-mcp](https://github.com/CoplayDev/unity-mcp)** (MCP for Unity by Coplay): an MCP server the agent's harness connects to.

No LLM is in the loop. A script plays the agent: it sends exactly the shell commands or MCP requests an agent would send and records what would enter the model's context. No paid API was called.

## Reproduce

Setup, once: clone unity-mcp at the tag (`git clone -b v10.3.0 https://github.com/CoplayDev/unity-mcp`), copy `bench/project` to a new folder, point `Packages/manifest.json` at the clone's `MCPForUnity` folder, copy `unity/Editor` to `Assets/Editor/AgentBridge`, open it with `unity-bridge open`, then `unity-bridge run bench/project/setup_scene.cs` and `unity-bridge execute MCPForUnity.Editor.McpCiBoot.StartStdioForCi`. Then three commands:

```sh
python3 -m venv .venv && .venv/bin/pip install uv tiktoken cairosvg   # tokenizer, MCP server launcher, PNG banner
BENCH_PROJECT=/path/to/BenchProject .venv/bin/python bench/capture_context.py --live
BENCH_PROJECT=/path/to/BenchProject .venv/bin/python bench/run_bench.py && .venv/bin/python bench/make_charts.py && .venv/bin/python bench/make_banner.py
```

`.venv/bin` must be on `PATH` (the server is started with `uvx`). A full run takes about 30 minutes.

## Versions and machine

The exact values of each run are in [`results/env.json`](results/env.json).

| | |
|---|---|
| Agent-Unity Bridge | 2.1.0, client built from this branch (`cargo build --release`), editor folder from `unity/Editor` |
| unity-mcp | latest release at the time, **v10.3.0** (tag commit `aa5fc638`): Unity package `com.coplaydev.unity-mcp` 10.3.0 from the tag, server `mcpforunityserver==10.3.0` from PyPI started as its docs write it into a client config: `uvx --from mcpforunityserver==10.3.0 mcp-for-unity --transport stdio` |
| Unity | 6000.3.13f1, one editor with both packages installed, Built-in render pipeline |
| Machine | 8 vCPU, 24 GB RAM, Linux, headless Xvfb display with software OpenGL (no GPU). Other programs were running on the machine; both tools were measured in alternating order so drift hits both equally |
| Tokenizer | `o200k_base` (tiktoken). Claude's tokenizer is not public; one published tokenizer for both tools keeps the ratios honest |

## Project

A new, nearly empty Unity project (`bench/project` holds every file we added):

- `Assets/Scripts/Mover.cs`: one MonoBehaviour that spins, counts frames (`ticks`) and activates a `Ready` object one second into Play.
- `Assets/Tests/Editor`: three trivial EditMode tests.
- `setup_scene.cs`: builds `Assets/Scenes/Bench.unity` (camera, light, floor, `Player` cube with `Mover`, `Ready` marker). Run once with `unity-bridge run bench/project/setup_scene.cs`.
- `Packages/manifest.json`: `com.coplaydev.unity-mcp` (file reference to the v10.3.0 tag), `com.unity.test-framework`, `com.unity.ugui`, `com.unity.nuget.newtonsoft-json`; the bridge folder copied to `Assets/Editor/AgentBridge` as its README says.

The unity-mcp editor side was put on stdio with its own CI entry point, `MCPForUnity.Editor.McpCiBoot.StartStdioForCi` (it pins stdio for the session without changing saved preferences). v10 defaults to its HTTP transport; the tool list and the answers are the same on both transports, latency may differ slightly.

## What is measured

### 1. Fixed context ([`capture_context.py`](capture_context.py) -> `results/context_*.json`)

- **unity-mcp**: the `instructions` string from `initialize` plus every tool definition from `tools/list` (name, description, input schema), serialized as JSON, which is what a client turns into the model's tool list. Captured with the editor connected (`--live`; the server then applies the editor's tool-group settings) and without (`offline`; the server then lists every tool). Captured again with only the `core` group (the smallest set), with core plus the two groups our task list needs (`testing` for tests, `scripting_ext` for `execute_code`), and with every group on. Resources (`resources/list`) are fetched on demand by clients and are **not** counted.
- **Agent-Unity Bridge**: an agent needs the rules (`unity-bridge hook remind`, the text a Claude Code hook puts in context at session start) and `unity-bridge --help`. We also show an upper bound where the agent reads the whole command manual `docs/COMMANDS.md`. Per-command help beyond `--help` does not exist; the manual is the realistic ceiling.
- Both tools also cost the harness's own tool definitions (Claude Code's Bash tool for the bridge, the MCP plumbing for unity-mcp); those are not counted on either side.

### 2. Per-task tokens ([`tasks.py`](tasks.py), [`harness.py`](harness.py) -> `results/tasks_runs.csv`, `results/transcripts/`)

Every task is done the way each tool's own docs and descriptions say to do it, with default options:

| Task | Agent-Unity Bridge | unity-mcp |
|---|---|---|
| Read editor state | `status` | read resource `mcpforunity://editor/state` (the instructions say to use resources for state) |
| List scene hierarchy | `dump` | `manage_scene` `get_hierarchy` |
| Find object, read component | `get Player Mover` | `find_gameobjects` (returns ids) + read resource `.../gameobject/{id}/component/Mover` |
| Set a serialized field | `set Player Mover.speed 2` | `manage_components` `set_property` |
| Add a component | `add-component Player Rigidbody` | `manage_components` `add` |
| Create an object | `run -e '...CreatePrimitive...'` (the bridge has no create command) | `manage_gameobject` `create` |
| Run a C# snippet | `run -e '...'` | `execute_code` `execute` |
| Camera screenshot to a file | `screenshot PATH --camera main` | `manage_camera` `screenshot` with `camera` |
| Play, wait for a condition, stop | `play`, `wait active:Ready`, `stop` | `manage_editor` `play`, poll `find_gameobjects Ready` until found, `manage_editor` `stop` (no blocking wait exists, so the client polls back to back) |
| Recompile after a script edit, get errors | `refresh` (lists errors) | `refresh_unity` (compile `request`, wait for ready) + `read_console` errors, as its instructions say |
| Read the console after a compile error | `console` | `read_console` errors and warnings |
| Run EditMode tests | `run-tests EditMode` | `run_tests` + `get_test_job` with `wait_timeout` until done |

- **Request tokens**: bridge, the command line as typed; unity-mcp, the tool name plus the JSON arguments (resource reads: the URI).
- **Response tokens**: bridge, everything the command prints (stdout and stderr); unity-mcp, the text content of the result (or the resource text).
- Absolute paths are replaced by `/path/to/BenchProject` (and the home folder by `~`) in both tools' text before counting, so the location of the project does not change the numbers.
- **Images**: both tools write the screenshot to a file and return its path by default. unity-mcp can also return the image inline (`include_image`); that variant is in `results/screenshot_inline_runs.csv` with the base64 size and pixel size, kept out of the token charts because a model client receives it as an image, not as text.

Every run of "Run a C# snippet" and "Create an object" sends different code (a changing constant), so neither tool answers from a compile cache: the bridge caches compiled snippets, and an agent rarely sends the same code twice. The snippet is `UnityEngine.Object.FindObjectsByType<Transform>(...)`: with plain `Object`, unity-mcp's `execute_code` (which falls back to the C# 6 CodeDom compiler when Roslyn is not installed, the default) reports an ambiguous reference, so both tools get the fully qualified name.

The "Run EditMode tests" task starts from the saved scene for both tools (`open-scene --force`, outside the measurement): the bridge refuses to run tests over unsaved scene edits left by earlier tasks.

### 3. Latency

Wall-clock seconds per task as the agent sees it: for the bridge, from process start to exit of each command; for unity-mcp, from sending the request to receiving the response on a server that is already running and connected. Two warm-up runs, then the median of 10 runs. The two tools alternate which goes first in each round. Agent thinking time is not included on either side.

**Cold start** (`results/coldstart.csv`): bridge, a fresh `unity-bridge status` process (every bridge call is a cold process); unity-mcp, spawning the server, `initialize`, `tools/list` and the first answer from the editor (`editor/state`). The `uvx` package cache was warm, so a first-ever install is not in these numbers.

### 4. Scenario

One realistic job, from a project with a compile error: read the errors, fix the file (the agent's own edit, identical for both and not counted), recompile and confirm, enter Play, wait until `Ready`, read `Mover.ticks`, take a camera screenshot, stop. `results/scenario_runs.csv`: tokens, seconds and round trips per run, every step in `results/transcripts/scenario__*.json`.

## How the runs went

- `tasks_runs.csv` holds every run (2 warm-ups, marked `warmup=1`, and 10 measured) of every task. The runs came from three sessions on the same editor: the first session stopped at the tests task when a modal Save dialog blocked the editor (our setup step had called `SaveOpenScenes`; it now reopens the saved scene instead); the tests task, the scenario and the cold starts ran in a second session; "Run a C# snippet" and "Create an object" were run again in a third session once they sent different code on every run. Each task's rows come from one session.
- Every run is checked (column `ok`): the answer must contain what the task asked for (the errors, the field value, `3 passed`, the image path). All measured runs passed.
- The unity-mcp server listed all 48 tools both with the editor connected (a fresh install has every tool group switched on in the editor) and without it.

## Caveats

- The token counts are for o200k_base. Claude's own tokenizer gives different absolute numbers; both tools are text and JSON, so the ratio should hold roughly, not exactly.
- Fixed context is paid once per session but re-sent with every model turn; prompt caching makes the re-sends cheaper but it still fills the context window. We report the one-time count.
- MCP clients differ in how they present tool definitions to the model; we count the JSON the server returns. Some clients defer or search tool definitions instead of loading all of them; with such a client the fixed cost of unity-mcp is lower.
- Polling: an MCP agent would usually think between polls, so in practice it polls less often than our back-to-back loop but each poll then costs a model turn. The bridge's `wait` blocks inside the editor in one call.
- unity-mcp also ships a CLI (`unity-mcp`) that talks to its HTTP server. It is not what this benchmark measures; we measured its primary interface, MCP.
- Only one machine, Linux, software rendering. On macOS or Windows with a GPU both tools will be faster at captures.
- Both packages were installed in the same project, so each editor-side tick runs both; that cost falls on both tools.
- Telemetry of the unity-mcp server is on by default; we switched it off (`DISABLE_TELEMETRY=1`) so the benchmark sends nothing out. It reports in the background and should not change the results.
