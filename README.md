<p align="center"><img src="docs/img/banner.png" alt="Agent-Unity Bridge: the Unity editor, driven from the shell by AI agents" width="760"></p>

# Agent-Unity Bridge

**AI coding agents drive an open Unity editor from the shell.** Compile, test, play, read the scene, edit what the Inspector shows, capture, and run C# inside the running game, with one small CLI and no scripts added to your project.

[![MIT licence](https://img.shields.io/badge/licence-MIT-blue)](LICENSE) ![Unity 6](https://img.shields.io/badge/Unity-6-black) ![macOS and Linux](https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey)

Measured against [unity-mcp](https://github.com/CoplayDev/unity-mcp) v10.3.0 on the same editor and the same tasks ([method](bench/METHOD.md), [raw data](bench/results/)):

- **25x fewer tokens before the first action.** The bridge costs an agent 1,148 tokens of rules and `--help`; unity-mcp's default tool list is 29,168 (17,606 with every optional tool group off).
- **2.3x fewer tokens across 12 common tasks** (1,068 vs 2,408), because answers are short text instead of JSON envelopes.
- **About the same speed.** Each tool wins some tasks; a realistic fix-play-check job took 18.2 s vs 19.8 s. A bridge call starts in 0.05 s; the MCP server needs 2.0 s to start and connect.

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

Twelve tasks, each done the way each tool's own docs say, ten measured runs after two warm-ups, medians shown. Tokens counted with `o200k_base` for both tools, request plus response. Every bar traces to rows in [`bench/results/`](bench/results/).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/tasks-tokens-dark.svg">
  <img alt="Tokens per task for twelve tasks, bridge versus unity-mcp" src="docs/img/tasks-tokens-light.svg">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/tasks-latency-dark.svg">
  <img alt="Wall-clock seconds per task for twelve tasks, bridge versus unity-mcp" src="docs/img/tasks-latency-light.svg">
</picture>

A realistic job, from a project with a compile error: read the errors, fix the file, recompile, enter Play, wait until the game is ready, read a value, take a screenshot, stop.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/scenario-dark.svg">
  <img alt="Scenario totals: 341 vs 606 tokens, 18.2 vs 19.8 seconds, 7 vs 9 round trips" src="docs/img/scenario-light.svg">
</picture>

**Where unity-mcp is better or equal.** Its answers are shorter for setting a field (69 vs 87 tokens), adding a component (72 vs 93) and reading the console (65 vs 84): the bridge adds a line of context there, such as "the scene has unsaved changes". It creates an object 4x faster (0.32 s vs 1.25 s), because it has a create tool and the bridge compiles a C# snippet for it. It recompiled (4.55 s vs 5.37 s) and ran the tests (2.49 s vs 3.02 s) faster in our runs. Play, wait and stop took the same 7.1 s. Its server, once running, also answers small reads within a fifth of a second, so the bridge's lead there is small in absolute terms.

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
