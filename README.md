# Agent-Unity Bridge

**AI agents drive an open Unity editor from the command line.** Compile, test, play, read the game's state, tap, wait, capture, and run C# inside the running game without adding a single script to the project.

Unity was built for a person with a mouse. An agent working in it pays for that every minute: each small probe is a script in the project, each script is a compile and a domain reload, and "where is the game now?" is answered with a screenshot. This bridge removes those costs.

```
agent  ->  unity-bridge (Rust, one small binary)  ->  command file  ->  the open Unity editor  ->  result file  ->  agent
```

## What it does

| You want to | Command | Cost |
|---|---|---|
| Run C# in the running game | `unity-bridge run -e 'Kit.State()'` | about 0.6 s, no project compile, no domain reload, works in Play mode |
| Run a whole scenario in one call | `unity-bridge run scenario.cs out.png` | one call instead of twenty |
| Know where the game is | `unity-bridge state` | 0.2 s, text, no screenshot |
| Click what the player clicks | `unity-bridge tap "Shop"` | by name, path or the text on the button |
| Wait for a moment | `unity-bridge wait "active:Result View" --timeout 600` | blocks inside the editor, returns once |
| Compile and list errors | `unity-bridge refresh` | Unity's own compile time |
| Run tests | `unity-bridge run-tests EditMode --filter Shop` | |
| Play, stop, capture | `play`, `stop`, `screenshot out.png` | |
| Read the Console | `unity-bridge console --since 5m` | errors and warnings, repeats counted once, one stack frame each; works right after a failed compile |
| See the scene without Play mode | `unity-bridge screenshot hero.png --target Assets/Prefabs/Hero.prefab --angles front,side,top,iso --sheet` | renders cameras into PNGs, also on a server with no GPU; empty images fail |
| Change what the Inspector shows | `unity-bridge set Hero Rigidbody.mass 5`, `get`, `add-component`, `remove-component` | Undo and prefab overrides like a person's edit; prefabs and assets are saved |
| Cure a slow editor | `unity-bridge restart` | about 35 s for a fresh editor |

All commands are in [docs/COMMANDS.md](docs/COMMANDS.md).

## The idea: code without a compile

The usual way to look inside a running Unity game is to add an editor script, wait for the project to compile and the domain to reload, and leave Play mode first because scripts cannot change during it. In our own project that loop took 15 to 20 seconds on a fresh editor and minutes on an editor that had been open for days.

`unity-bridge run` compiles your snippet **outside** the editor with Unity's own C# compiler, against the project's compiled assemblies, in about half a second. The editor loads the result into the running domain and calls it. Nothing is added to the project, nothing reloads, and it works in the middle of Play mode.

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

The snippet sees everything the project sees: your game code, Unity, your plugins. `Kit` is a small toolbox (find, tap, texts, dump, wait, capture, and reflection helpers to reach private members).

## Editor health

A Unity editor that stays open for days gets slower with every domain reload. We measured it on our own project: entering Play mode went from 8 seconds to 8 minutes over ten days, and a restart brought it back to 8 seconds. That one effect cost about 17 hours of waiting in nine days.

The bridge measures every domain reload. `status` shows the health, and when reloads pass 30 seconds the client restarts an idle editor by itself before the next `play`, `refresh` or test run (switch it off with `--no-restart` or `UNITY_BRIDGE_AUTO_RESTART=0`).

## Built for many agents and one human

- One command at a time per editor, in arrival order. `status` always answers at once.
- Commands survive domain reloads, Play mode entry and exit, and editor restarts: they are files, not a connection.
- While a person is in Play mode, agent commands wait instead of interrupting (override with `--force`).
- Play mode started by the bridge is muted and keeps running while Unity is in the background.
- A command that would close the editor by accident is refused.
- The editor window title shows what the bridge is doing.

## Install

**1. The editor side.** Copy the `unity/Editor` folder into your project as `Assets/Editor/AgentBridge` (this is the path we use every day). The folder is also a Unity package: `https://github.com/Wiserax/agent-unity-bridge.git?path=unity` in the Package Manager; this route is new and less tested.

Install or update it only while the editor is **not** in Play mode: Unity recompiles when scripts change, and a recompile under a running game breaks that Play session.

**2. The command line.**

```sh
cd cli
cargo build --release
cp target/release/unity-bridge /usr/local/bin/
```

**3. Point it at a project** (first match wins): the `UNITY_BRIDGE_PROJECT` environment variable, then `~/.config/unity-bridge/config.json` (`{"project": "/path/to/project"}`), then the Unity project around the current folder.

```sh
unity-bridge open      # starts the editor if it is not running
unity-bridge status
```

Requirements: Unity 6, macOS or Linux (Linux support is new; Windows is not tested yet), Rust to build the client. On Linux the editor is found in `~/Unity/Hub/Editor/<version>/Editor` (set `UNITY_BRIDGE_APP` to that folder if yours is elsewhere), and it needs a display: on a server start Xvfb and set `DISPLAY` before `unity-bridge open`. The snippet compiler is the one inside your Unity install; nothing else is needed.

## Give it to your agent

Put this in your agent's instructions:

```
Unity work goes through `unity-bridge` (see `unity-bridge --help`). Never start a second Unity on the project.
To look inside the game, do not add scripts to the project: use `unity-bridge state`, `dump`, `tap`, `wait`,
or `unity-bridge run file.cs` for anything else. Take a screenshot only as final proof, never to find out
where the game is. One `run` with yields can do a whole check in one call.
```

## Agents that forget still use it right

Instructions get lost: a new session, a compacted context, a worker started in another folder. So the bridge does not rely on them alone.

- **The tool teaches.** A compile that included a new throwaway script, three screenshots in a row, or the same call five times in a minute each get a `tip:` line naming the cheaper command, on the very call where it happens.
- **Hooks for Claude Code.** `unity-bridge hook remind` prints the rules at session start and after every compaction; `unity-bridge hook guard` blocks shell commands that start, script or kill Unity directly. In `settings.json`:

```json
"hooks": {
  "SessionStart": [{ "hooks": [{ "type": "command", "command": "unity-bridge hook remind" }] }],
  "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "unity-bridge hook guard" }] }]
}
```

- **The editor protects a person who is playing.** The bridge sets Unity's "Script Changes While Playing" to "Recompile After Finished Playing", so a script changed by an agent never recompiles under a running game.
- **A wait never holds the queue.** While one agent waits for a moment in the game, other commands, above all `stop`, keep running.

## It improves itself

`unity-bridge feedback "what was slow or missing"` takes one line from any agent. `unity-bridge report` puts the logs and that feedback on one page: editor hours, compiles, median Play entry, how much of the work used the cheap commands, which habits the tips caught, the slowest commands. Read it, fix the top item, measure again.

## Status

Version 2.1 (2.1 added `console`, camera and multi-angle captures, and the Inspector edits). Made by one studio for its own mobile game and used there daily by many agents on two editors. The command line was rewritten from Python to Rust, and `run`, the kit commands, health and restart are new in 2.0. Expect rough edges outside our setup, and tell us about them in the issues.

MIT licence.
