<p align="center"><img src="docs/img/banner.png" alt="Agent-Unity Bridge: the Unity editor, driven from the shell by AI agents" width="760"></p>

# Agent-Unity Bridge

**Any coding agent with a shell drives an open Unity editor through one small CLI, with no scripts added to your project.**

[![MIT licence](https://img.shields.io/badge/licence-MIT-blue)](LICENSE) ![Unity 6](https://img.shields.io/badge/Unity-6-black) ![macOS and Linux](https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey)

Measured against [unity-mcp](https://github.com/CoplayDev/unity-mcp) v10.3.0 on the same editor and tasks:

- **1,148 tokens** of fixed context before the first action, vs **17,606 to 29,168** for unity-mcp.
- **2x to 3.6x faster** on reads and Inspector edits.
- **45x faster** cold start: 0.05 s to the first answer, vs 2.05 s.
- **2.3x fewer tokens** over twelve common tasks.

## Quick example

```
$ unity-bridge refresh
refresh: ok in 9.6 s: scripts compiled, no compile errors
$ unity-bridge set Player Mover.speed 2
set: ok in 0.0 s: set Mover.speed on Player, scene not saved
$ unity-bridge play
play: ok in 5.3 s: in Play mode, muted, running in the background: Bench
$ unity-bridge run-tests EditMode
run-tests: ok in 3.0 s: 3 passed, 0 failed, 0 skipped of 3 in 0.1 s
```

Then tell your agent: *"Unity work goes through `unity-bridge` (see `unity-bridge --help`)."* That is all it needs.

## Benchmarks

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/tasks-faster-dark.svg">
  <img alt="Tasks where the bridge is faster, in seconds: find object and read component 0.05 vs 0.19 (3.6x); list hierarchy 0.05 vs 0.14 (2.8x); set a field 0.06 vs 0.15 (2.6x); read editor state 0.04 vs 0.08 (2.0x); run a C# snippet 1.25 vs 1.71 (1.4x); camera screenshot 0.24 vs 0.32 (1.3x); about equal: add a component 0.17 vs 0.18" src="docs/img/tasks-faster-light.svg">
</picture>

Twelve tasks, ten measured runs each, medians shown. Answers are short text instead of JSON envelopes, so most tasks cost fewer tokens.
A full fix, play and check job took about the same time with both tools (18.2 s vs 19.8 s) and 1.8x fewer tokens with the bridge.

unity-mcp is faster at creating objects, recompiling and running tests, and it has a much larger tool catalogue.
All numbers, losses included: [bench/RESULTS.md](bench/RESULTS.md). Method and how to reproduce: [bench/METHOD.md](bench/METHOD.md).

## Install

1. **Editor side.** Copy `unity/Editor` into your project as `Assets/Editor/AgentBridge`, while the editor is not in Play mode. Add `AgentBridge/` to `.gitignore`.
2. **CLI.** `cd cli && cargo build --release`, then copy `target/release/unity-bridge` to a folder on your `PATH`.
3. **Project.** Run it inside the project, or set `UNITY_BRIDGE_PROJECT`. `unity-bridge open` starts the editor if needed.

More options (Unity package, config file, Linux servers): [docs/HOW_IT_WORKS.md](docs/HOW_IT_WORKS.md#install-in-detail).

## Commands

| Area | Commands |
|---|---|
| Editor | `open`, `status`, `refresh`, `open-scene`, `restart [--if-slow]` |
| Play | `play [--fast]`, `stop`, `timescale X` |
| Look | `state`, `dump`, `texts`, `clickables`, `console` |
| Act and wait | `tap TARGET`, `wait CONDITION` |
| Inspector edits | `get`, `set`, `add-component`, `remove-component` |
| Code | `run FILE.cs`, `run -e 'code'`, `run-tests EditMode\|PlayMode` |
| Capture | `screenshot PATH`, `--camera`, `--scene-view`, `--angles` |
| Devices | `device COMMAND` (a dev build on an emulator or phone: state, tap, wait, events, account, type, logcat, boot, snapshots), `device run FILE.steps` |
| Suites | `suite plan`, `suite run` (N emulators, `--schedule steal`), `suite validate`, `lanes view` |
| Feedback | `feedback "what cost you time"`: one line, any folder. Agents, please use it |

All commands, options and exit codes: [docs/COMMANDS.md](docs/COMMANDS.md).

## More

- [Benchmarks](docs/BENCHMARKS.md): token and scenario charts, full tables.
- [Comparison with unity-mcp](docs/COMPARISON.md): feature table, and when to pick unity-mcp instead.
- [How it works](docs/HOW_IT_WORKS.md): design, many agents and one human, editor health, agent hooks, `run` snippets.
- [FAQ](docs/FAQ.md)

Works with Claude Code, Codex CLI, Gemini CLI, Aider or your own scripts. No MCP needed.

**Platforms and status.** macOS and Linux (Windows untested), Unity 6. Version 2.1, used daily by many agents on two editors.
Contributions welcome: [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

MIT, see [LICENSE](LICENSE).
