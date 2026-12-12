# How it works

```
agent  ->  unity-bridge (Rust, one small binary)  ->  command file  ->  the open Unity editor  ->  result file  ->  agent
```

The editor side (`unity/Editor`, plain C#) watches `<project>/AgentBridge/inbox`, runs one command at a time on the main thread, and writes the answer to `outbox`. A heartbeat file says what the editor is doing, so `status` answers at once even while a long command runs. The client turns the answer into short text; `--json` gives the raw result.

## Why a CLI is cheaper than an MCP server

- **No schema in context.** An MCP server hands the model every tool's name, description and JSON schema before it does anything, and that block rides along with every turn. A shell tool is already there; the agent reads `unity-bridge --help` (892 tokens) once, when it needs it.
- **Compact text out.** `unity-bridge dump` lists the benchmark scene in 62 tokens where the JSON hierarchy takes 442. An answer says what happened in one line, then the details, with repeats folded (`console`) and paths only where useful.
- **One call does the job.** `wait "active:Ready"` blocks inside the editor until the moment comes; `refresh` compiles and lists the errors in the same answer; `run-tests` returns the totals. An MCP client polls, or makes a second call to fetch the result.
- **Nothing to keep running.** Each command is a 0.7 MB native process that exits when it answers. No Python, no server, no port. Commands are files the editor picks up, so they survive domain reloads, Play mode changes and editor restarts.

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

## Many agents and one human

One command at a time per editor, in arrival order. Commands survive domain reloads, Play mode changes and editor restarts: they are files, not a connection. While a person is in Play mode, agent commands wait instead of interrupting (override with `--force`). Play mode started by the bridge is muted and keeps running while Unity is in the background. A command that would close the editor by accident is refused, and the editor window title shows what the bridge is doing.

## Editor health

A Unity editor that stays open for days gets slower with every domain reload. We measured it on our own project: entering Play mode went from 8 seconds to 8 minutes over ten days, and a restart brought it back to 8 seconds. The bridge measures every domain reload; `status` shows the health, and when reloads pass 30 seconds the client restarts an idle editor by itself before the next `play`, `refresh` or test run (switch it off with `--no-restart` or `UNITY_BRIDGE_AUTO_RESTART=0`).

## Hooks: agents that forget still use it right

A compile that included a new throwaway script, three screenshots in a row, or the same call five times in a minute each get a `tip:` line naming the cheaper command, on the very call where it happens. For Claude Code, `unity-bridge hook remind` prints the rules at session start and after every compaction (when the session is in a Unity project, in the configured project, or in a folder listed in `UNITY_BRIDGE_REMIND_IN`), and `unity-bridge hook guard` blocks shell commands that start, script or kill Unity directly:

```json
"hooks": {
  "SessionStart": [{ "hooks": [{ "type": "command", "command": "unity-bridge hook remind" }] }],
  "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "unity-bridge hook guard" }] }]
}
```

The bridge also sets Unity's "Script Changes While Playing" to "Recompile After Finished Playing", so a script changed by an agent never recompiles under a running game.

## It improves itself

`unity-bridge feedback "what was slow or missing"` takes one line from any agent. `unity-bridge report` puts the logs and that feedback on one page: editor hours, compiles, median Play entry, how much of the work used the cheap commands, which habits the tips caught, the slowest commands.

## Install in detail

**1. The editor side.** Copy the `unity/Editor` folder into your project as `Assets/Editor/AgentBridge` (the path we use every day). The folder is also a Unity package: `https://github.com/Wiserax/agent-unity-bridge.git?path=unity` in the Package Manager; this route is newer and less tested. Install or update it only while the editor is **not** in Play mode: Unity recompiles when scripts change, and a recompile under a running game breaks that Play session. Add `AgentBridge/` to your `.gitignore`.

**2. The command line.** `cd cli && cargo build --release`, then copy `target/release/unity-bridge` to a folder on your `PATH`.

**3. Point it at a project** (first match wins): the `UNITY_BRIDGE_PROJECT` environment variable, then `~/.config/unity-bridge/config.json` (`{"project": "/path/to/project"}`), then the Unity project around the current folder. `unity-bridge open` starts the editor if it is not running.

## Platforms

- **macOS**: the original platform.
- **Linux**: tested on Ubuntu with Xvfb and software OpenGL, the setup of the benchmark. The editor is found in `~/Unity/Hub/Editor/<version>/Editor` (or set `UNITY_BRIDGE_APP`); on a server start Xvfb and set `DISPLAY` before `unity-bridge open`.
- **Windows**: not tested yet.
- **Unity 6** (6000.0 or later). The snippet compiler is the one inside your Unity install; nothing else is needed at run time. Rust is needed to build the client.

## Status

Version 2.1 (2.1 added `console`, camera and multi-angle captures, and the Inspector edits). Made by one studio for its own mobile game and used there daily by many agents on two editors. Expect rough edges outside our setup, and tell us about them in the issues. Contributions are welcome: see [CONTRIBUTING.md](../CONTRIBUTING.md).
