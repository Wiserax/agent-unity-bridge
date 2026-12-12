<p align="center"><img src="docs/img/banner.png" alt="Agent-Unity Bridge: the Unity editor, driven from the shell by AI agents" width="760"></p>

# Agent-Unity Bridge

**AI coding agents drive an open Unity editor from the shell.** Compile, test, play, read the scene, edit what the Inspector shows, capture, and run C# inside the running game, with one small CLI and no scripts added to your project.

[![MIT licence](https://img.shields.io/badge/licence-MIT-blue)](LICENSE) ![Unity 6](https://img.shields.io/badge/Unity-6-black) ![macOS and Linux](https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey)

Measured against [unity-mcp](https://github.com/CoplayDev/unity-mcp) v10.3.0 on the same editor and the same tasks ([method](bench/METHOD.md), [raw data](bench/results/)):

- **25x fewer tokens before the first action.** The bridge costs an agent 1,148 tokens of rules and `--help`; unity-mcp's default tool list is 29,168 (17,606 with every optional tool group off).
- **2.3x fewer tokens across 12 common tasks** (1,068 vs 2,408), because answers are short text instead of JSON envelopes.
- **2x to 3.6x faster on reads and Inspector edits.** Reading the editor state, the hierarchy or a component, and setting a field take 0.04 to 0.06 s vs 0.08 to 0.19 s. A bridge call starts in 0.05 s; the MCP server needs 2.0 s to start and connect. unity-mcp is faster at other tasks, so a whole fix-play-check job took about the same time (18.2 s vs 19.8 s).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/context-dark.svg">
  <img alt="Tokens in context before the first Unity action: bridge rules and help 1,148; with the full manual 5,786; unity-mcp core tools only 17,606; unity-mcp default 29,168" src="docs/img/context-light.svg">
</picture>

## Try it in a minute

```sh
git clone https://github.com/Wiserax/agent-unity-bridge && cd agent-unity-bridge
(cd cli && cargo build --release) && cp cli/target/release/unity-bridge ~/.local/bin/   # any folder on PATH
cp -r unity/Editor /path/to/YourProject/Assets/Editor/AgentBridge                      # the editor side
cd /path/to/YourProject && unity-bridge open && unity-bridge status
```

```
$ unity-bridge get Player Mover
get: ok in 0.0 s: Mover on Player
  speed (float) = 2
  ticks (int) = 0
  ready (GameObject) = Ready (GameObject)
```

Then tell your agent: *"Unity work goes through `unity-bridge` (see `unity-bridge --help`)."* That line and `--help` are all it needs.

## Why a CLI is cheaper than an MCP server

- **No schema in context.** An MCP server hands the model every tool's name, description and JSON schema before it does anything, and that block rides along with every turn. A shell tool is already there; the agent reads `unity-bridge --help` (892 tokens) once, when it needs it.
- **Compact text out.** `unity-bridge dump` lists the benchmark scene in 62 tokens where the JSON hierarchy takes 442. An answer says what happened in one line, then the details, with repeats folded (`console`) and paths only where useful.
- **One call does the job.** `wait "active:Ready"` blocks inside the editor until the moment comes; `refresh` compiles and lists the errors in the same answer; `run-tests` returns the totals. An MCP client polls, or makes a second call to fetch the result.
- **Nothing to keep running.** Each command is a 0.7 MB native process that exits when it answers. No Python, no server, no port. Commands are files the editor picks up, so they survive domain reloads, Play mode changes and editor restarts.

## Benchmarks

Twelve tasks, each done the way each tool's own docs say, ten measured runs after two warm-ups, medians shown. Tokens counted with `o200k_base` for both tools, request plus response. Below are the tasks where the bridge does better, plus the ones where the two tools are about equal (within 15%). All twelve tasks, losses included, are in [bench/RESULTS.md](bench/RESULTS.md), and every number traces to rows in [`bench/results/`](bench/results/).

### Where the bridge is faster

| Task | Bridge | unity-mcp | |
|---|---:|---:|---|
| Find an object, read a component | 0.05 s | 0.19 s | **3.6x faster** |
| List the scene hierarchy | 0.05 s | 0.14 s | **2.8x faster** |
| Set a serialized field | 0.06 s | 0.15 s | **2.6x faster** |
| Read the editor state | 0.04 s | 0.08 s | **2.0x faster** |
| Run a C# snippet | 1.25 s | 1.71 s | **1.4x faster** |
| Camera screenshot to a file | 0.24 s | 0.32 s | **1.3x faster** |
| Cold start to the first answer | 0.05 s | 2.05 s | **45x faster** |

The gaps on reads and edits are a tenth of a second per call; they add up over a long session. About equal: adding a component (0.17 s vs 0.18 s) and play, wait, stop (7.1 s for both).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/tasks-faster-dark.svg">
  <img alt="Tasks where the bridge is faster, in seconds: find object and read component 0.05 vs 0.19 (3.6x); list hierarchy 0.05 vs 0.14 (2.8x); set a field 0.06 vs 0.15 (2.6x); read editor state 0.04 vs 0.08 (2.0x); run a C# snippet 1.25 vs 1.71 (1.4x); camera screenshot 0.24 vs 0.32 (1.3x); about equal: add a component 0.17 vs 0.18" src="docs/img/tasks-faster-light.svg">
</picture>

### Where the bridge uses fewer tokens

| Task | Bridge | unity-mcp | |
|---|---:|---:|---|
| Fixed context before the first action | 1,148 | 17,606 to 29,168 | **15x to 25x fewer** |
| List the scene hierarchy | 62 | 442 | **7.1x fewer** |
| Create an object | 97 | 311 | **3.2x fewer** |
| Read the editor state | 151 | 442 | **2.9x fewer** |
| Find an object, read a component | 52 | 151 | **2.9x fewer** |
| Run EditMode tests | 136 | 372 | **2.7x fewer** |
| Recompile, get errors | 67 | 171 | **2.6x fewer** |
| Play, wait for a condition, stop | 83 | 123 | **1.5x fewer** |
| Camera screenshot to a file | 95 | 122 | **1.3x fewer** |
| All twelve tasks together | 1,068 | 2,408 | **2.3x fewer** |

About equal: running a C# snippet (61 vs 68 tokens).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/tasks-fewer-tokens-dark.svg">
  <img alt="Tasks where the bridge uses fewer tokens: list hierarchy 62 vs 442 (7.1x); create an object 97 vs 311 (3.2x); read editor state 151 vs 442 (2.9x); find object and read component 52 vs 151 (2.9x); run tests 136 vs 372 (2.7x); recompile 67 vs 171 (2.6x); play, wait, stop 83 vs 123 (1.5x); camera screenshot 95 vs 122 (1.3x); about equal: run a C# snippet 61 vs 68" src="docs/img/tasks-fewer-tokens-light.svg">
</picture>

A realistic job, from a project with a compile error: read the errors, fix the file, recompile, enter Play, wait until the game is ready, read a value, take a screenshot, stop. The bridge used **1.8x fewer tokens** (341 vs 606) and **7 round trips instead of 9**. The time was about the same: 18.2 s vs 19.8 s.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/scenario-dark.svg">
  <img alt="Scenario totals: 341 vs 606 tokens, 18.2 vs 19.8 seconds, 7 vs 9 round trips" src="docs/img/scenario-light.svg">
</picture>

**Where unity-mcp does better.** It creates objects 4x faster, because it has a create tool and the bridge compiles a C# snippet for it. Its answers are shorter for setting a field, adding a component and reading the console, and it recompiled, ran the tests and read the console faster in our runs. The numbers are in [bench/RESULTS.md](bench/RESULTS.md).

**What these numbers do not show.** One Linux machine with software rendering; Claude's own tokenizer is not public, so absolute counts differ somewhat; some MCP clients load tool definitions lazily, which lowers unity-mcp's fixed cost; agent thinking time is not included. Everything is in [bench/METHOD.md](bench/METHOD.md), with three commands to reproduce.

## Feature comparison

| | Agent-Unity Bridge | unity-mcp |
|---|---|---|
| Interface | Shell command, any agent with a terminal | MCP tools, any MCP client, including chat apps without a shell |
| Fixed context | 1,148 tokens (rules + `--help`) | 17,606 to 29,168 tokens (by tool groups) |
| Runtime | One native binary, no server | Python server via `uv`, stdio or HTTP |
| Editor state, hierarchy, components | `status`, `state`, `dump`, `get` | resources, `manage_scene`, `find_gameobjects` |
| Set fields, add and remove components | yes, with Undo and prefab overrides | yes |
| Create objects, prefabs, materials, assets | through a `run` snippet | dedicated tools |
| C# snippets in the editor | `run`: compiled outside the editor against your assemblies; may `yield` over frames | `execute_code`: a method body, Roslyn if installed, else C# 6 |
| Play, stop, screenshots (game view, camera, scene view, several angles) | yes | yes |
| Image inline in the answer | no, always a file path | optional |
| A blank capture fails the command | yes | no equivalent found |
| Block until a game condition holds | `wait active:X`, `text:X`, `scene:X` | no, the client polls |
| Tap UI by name or visible text, list texts and clickables | yes | no built-in tool |
| Compile and list errors in one answer | `refresh` | `refresh_unity` + `read_console` |
| Console | repeats folded, markers, `--since` | `read_console` with filters and paging |
| Tests | `run-tests` waits and returns totals | `run_tests` + `get_test_job` |
| Editor health: reload timing, restart of a slow editor | yes | no equivalent found |
| Many agents on one editor: command queue, a person's Play session protected | yes | no equivalent found (routes between several editors) |
| Agent hooks: session rules, block direct Unity commands | for Claude Code | no |
| Script editing tools | no, agents edit files directly | yes, with validation |
| Build, packages, profiler, animation, VFX, shaders, UI Toolkit, ProBuilder, Cinemachine | no | yes |
| Unity API docs and reflection lookup | no | yes |
| Unity versions | Unity 6 | 2021.3 to 6.x |
| Platforms | macOS, Linux (Windows untested) | Windows, macOS, Linux |

**When to pick unity-mcp instead.** Your client only speaks MCP (a desktop chat app, some IDE assistants); you want an agent to build content through many specialised tools (materials, VFX, animation, builds, profiling); you are on Windows or an older Unity. It is a mature, widely used project with a large tool catalogue. The bridge is for coding agents with a shell that spend long sessions in one project and care about context and round trips.

## Commands

All of them, with options and examples: [docs/COMMANDS.md](docs/COMMANDS.md).

| Area | Commands |
|---|---|
| Editor | `open`, `status`, `refresh`, `open-scene`, `game-view-size`, `restart [--if-slow]`, `result ID` |
| Play | `play [--fast] [--scene S]`, `stop`, `timescale X` |
| Look, no script needed | `state`, `dump [OBJECT]`, `texts`, `clickables`, `active NAME`, `console [--since] [--grep] [--mark]` |
| Act and wait | `tap TARGET`, `wait CONDITION [--timeout S]` |
| Inspector edits | `get`, `set`, `add-component`, `remove-component` (Undo, prefab overrides, `--save` for scenes) |
| Code | `run FILE.cs [arg]`, `run -e 'code'`, `execute Type.Method`, `run-tests EditMode\|PlayMode` |
| Capture | `screenshot PATH`, `--camera NAME`, `--scene-view`, `--angles front,side,top,iso [--target X] [--sheet]` |
| Improve the bridge | `feedback "text"`, `report [--days N]`, `hook remind`, `hook guard` |

Every command takes `--timeout S`, `--json` (the raw result) and `-v`. Exit codes: 0 ok, 1 failed (compile errors, failed tests, a wait that timed out), 2 error, 3 editor not running, 4 client timeout, 5 refused.

## The idea: code without a compile

The usual way to look inside a running Unity game is to add an editor script, wait for the project to compile and the domain to reload, and leave Play mode first because scripts cannot change during it. In our own project that loop took 15 to 20 seconds on a fresh editor and minutes on an editor that had been open for days.

`unity-bridge run` compiles your snippet **outside** the editor with Unity's own C# compiler, against the project's compiled assemblies (about a second in the benchmark). The editor loads the result into the running domain and calls it. Nothing is added to the project, nothing reloads, and it works in the middle of Play mode.

```sh
unity-bridge run -e 'Object.FindObjectsByType<Canvas>(FindObjectsSortMode.None).Length'
```

A snippet with `yield` runs over many frames, so a full check is one command:

```csharp
// scenario.cs
Kit.Tap("Shop");
yield return Kit.Until(() => Kit.Active("Shop View"), 10, "the shop to open");
Kit.TimeScale(8f);
yield return Kit.Seconds(1);
yield return Kit.Shot(arg);
Kit.Result("texts: " + string.Join(" | ", Kit.Texts().Select(t => t.text).Take(10)));
```

```sh
unity-bridge run scenario.cs /abs/path/shop.png
```

The snippet sees everything the project sees: your game code, Unity, your plugins. `Kit` is a small toolbox (find, tap, texts, dump, wait, capture, Inspector-style field edits, and reflection helpers to reach private members).

## How it works

```
agent  ->  unity-bridge (Rust, one small binary)  ->  command file  ->  the open Unity editor  ->  result file  ->  agent
```

The editor side (`unity/Editor`, plain C#) watches `<project>/AgentBridge/inbox`, runs one command at a time on the main thread, and writes the answer to `outbox`. A heartbeat file says what the editor is doing, so `status` answers at once even while a long command runs. The client turns the answer into short text; `--json` gives the raw result.

**Built for many agents and one human.** One command at a time per editor, in arrival order. Commands survive domain reloads, Play mode changes and editor restarts: they are files, not a connection. While a person is in Play mode, agent commands wait instead of interrupting (override with `--force`). Play mode started by the bridge is muted and keeps running while Unity is in the background. A command that would close the editor by accident is refused, and the editor window title shows what the bridge is doing.

**Editor health.** A Unity editor that stays open for days gets slower with every domain reload. We measured it on our own project: entering Play mode went from 8 seconds to 8 minutes over ten days, and a restart brought it back to 8 seconds. The bridge measures every domain reload; `status` shows the health, and when reloads pass 30 seconds the client restarts an idle editor by itself before the next `play`, `refresh` or test run (switch it off with `--no-restart` or `UNITY_BRIDGE_AUTO_RESTART=0`).

**Agents that forget still use it right.** A compile that included a new throwaway script, three screenshots in a row, or the same call five times in a minute each get a `tip:` line naming the cheaper command, on the very call where it happens. For Claude Code, `unity-bridge hook remind` prints the rules at session start and after every compaction (when the session is in a Unity project, in the configured project, or in a folder listed in `UNITY_BRIDGE_REMIND_IN`), and `unity-bridge hook guard` blocks shell commands that start, script or kill Unity directly:

```json
"hooks": {
  "SessionStart": [{ "hooks": [{ "type": "command", "command": "unity-bridge hook remind" }] }],
  "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "unity-bridge hook guard" }] }]
}
```

The bridge also sets Unity's "Script Changes While Playing" to "Recompile After Finished Playing", so a script changed by an agent never recompiles under a running game.

**It improves itself.** `unity-bridge feedback "what was slow or missing"` takes one line from any agent. `unity-bridge report` puts the logs and that feedback on one page: editor hours, compiles, median Play entry, how much of the work used the cheap commands, which habits the tips caught, the slowest commands.

## Install

**1. The editor side.** Copy the `unity/Editor` folder into your project as `Assets/Editor/AgentBridge` (the path we use every day). The folder is also a Unity package: `https://github.com/Wiserax/agent-unity-bridge.git?path=unity` in the Package Manager; this route is newer and less tested. Install or update it only while the editor is **not** in Play mode: Unity recompiles when scripts change, and a recompile under a running game breaks that Play session. Add `AgentBridge/` to your `.gitignore`.

**2. The command line.** `cd cli && cargo build --release`, then copy `target/release/unity-bridge` to a folder on your `PATH`.

**3. Point it at a project** (first match wins): the `UNITY_BRIDGE_PROJECT` environment variable, then `~/.config/unity-bridge/config.json` (`{"project": "/path/to/project"}`), then the Unity project around the current folder. `unity-bridge open` starts the editor if it is not running.

## Platforms

- **macOS**: the original platform.
- **Linux**: tested on Ubuntu with Xvfb and software OpenGL, the setup of the benchmark. The editor is found in `~/Unity/Hub/Editor/<version>/Editor` (or set `UNITY_BRIDGE_APP`); on a server start Xvfb and set `DISPLAY` before `unity-bridge open`.
- **Windows**: not tested yet.
- **Unity 6** (6000.0 or later). The snippet compiler is the one inside your Unity install; nothing else is needed at run time. Rust is needed to build the client.

## FAQ

**Does my agent need MCP support?** No. Any agent that can run a shell command can use the bridge: Claude Code, Codex CLI, Gemini CLI, Aider, your own scripts.

**Can I use it together with unity-mcp?** Yes. The benchmark ran both in the same editor.

**Why count tokens with an OpenAI tokenizer?** It is published and reproducible; Claude's is not. Both tools are counted with the same one, so the ratios are fair; absolute numbers for Claude differ somewhat.

**Is the fixed-context number fair? Some clients load MCP tools lazily.** Then unity-mcp's fixed cost is lower in that client, and the per-task numbers are the ones to compare. We count what the server returns from `tools/list`, which most clients hand to the model as is.

**Does the bridge send anything anywhere?** No. It reads and writes files in your project and in `~/.config/unity-bridge`.

**What happens when a modal dialog is open in the editor?** The editor's main thread is blocked, so the bridge waits and `status` says the heartbeat is old. A person has to close the dialog.

## Status

Version 2.1 (2.1 added `console`, camera and multi-angle captures, and the Inspector edits). Made by one studio for its own mobile game and used there daily by many agents on two editors. Expect rough edges outside our setup, and tell us about them in the issues. Contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

MIT, see [LICENSE](LICENSE).
