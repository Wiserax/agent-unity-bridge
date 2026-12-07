# Commands

```
unity-bridge <command> [options]
```

Every command takes `--timeout S`, `--json` (the raw result) and `-v` (all log lines and warnings).
Exit codes: 0 ok, 1 failed (compile errors, failed tests, an exception, a wait that timed out), 2 error, 3 editor not running, 4 client timeout, 5 blocked (refused, see the message).

## Editor

| Command | What it does | Typical time |
|---|---|---|
| `status` | Bridge label, compiling, playing (by a human, or which agent started it and when, marked `= YOU` when it is yours), mute, queue, the last command and who sent it, scenes, Game view size, health, current compile errors. Answers at once, even while another command runs. | 0.2 s |
| `open` | Starts the editor visibly if it is not running and waits for the bridge. Never batch mode. | 1 s if open |
| `restart [--if-slow] [--force]` | Closes the editor and starts a fresh one. Refused while a command runs, the queue is not empty, Play mode is on or a scene is unsaved, unless `--force`. | about 35 s |
| `refresh` | Imports changed files, waits for the compiler, lists every error as `file(line,col): message`. | 2.5 s with nothing changed |
| `open-scene PATH` | Opens a scene. Refused if a scene has unsaved changes. | 1 s |
| `game-view-size WxH` | Sets the Game view rendering resolution, for example `1080x2316`. | instant |

## Play

| Command | What it does |
|---|---|
| `play [--scene PATH] [--hide-debug-console]` | Enters Play mode, muted, running while Unity is in the background. |
| `play --fast` | Enters without a domain reload (about 1 s). Static fields keep their values from the last session, so many games break on the second entry. Try it on your project before relying on it, and never use it for a final verification. |
| `stop` | Leaves Play mode and restores the mute state. |
| `screenshot PATH` | The Game view as a PNG. |

## Look and act without a script in the project

These work in Edit mode and in Play mode and cause no compile and no domain reload.

| Command | What it does |
|---|---|
| `state [--all]` | Play state, time scale, scenes, the canvases on screen (top first) and the first 20 things that can be clicked, with the text on it and whether it is enabled. `--all` lists every one. |
| `dump [OBJECT] [--depth N]` | The active hierarchy below an object (or all roots): name, components, text. |
| `texts` | Every visible text with its path. |
| `clickables` | Every object that handles clicks, with its text and whether it is interactable. |
| `tap TARGET` | Pointer down, up and click on a UI element. The target is an object name, the end of a path (`Shop View/Buy Button`) or the text the player sees. If nothing matches, the answer lists what can be tapped. A disabled element is refused. |
| `active NAME` | `true` or `false`. |
| `timescale X` | `Time.timeScale`. |
| `wait CONDITION [--timeout S]` | Blocks inside the editor until the condition holds, default 60 s. Conditions: `active:NAME`, `inactive:NAME`, `text:PART`, `notext:PART`, `scene:NAME`, `playing`, `stopped`. Join several with ` & `. |

## run: C# without a compile

```
unity-bridge run FILE.cs [arg]
unity-bridge run -e 'code' [arg]
unity-bridge run - [arg]            # code from stdin
```

The client compiles the snippet outside the editor (about 0.5 s) and the editor loads and calls it. The snippet may be:

- **one expression**: `unity-bridge run -e 'Time.timeScale'` returns its value;
- **statements**: use `return value;` or `Kit.Result(value)`;
- **a routine**: anything with `yield return` runs over many frames. Yield `null` (next tick), `Kit.Seconds(1.5)`, `Kit.Until(() => condition, timeoutSeconds, "what")`, a `Func<bool>`, or another routine such as `Kit.Shot(path)`;
- **a full file** with `public static class AebSnippet { public static object Run(string arg) ... }` when you need helper methods or types.

`arg` is the optional string after the file. Leading `using` lines are allowed. A full `AebSnippet` class is compiled as written, so it needs its own `using` lines; the other forms have these already imported: `System`, `System.Linq`, `System.Collections`, `System.Collections.Generic`, `UnityEngine`, `UnityEditor`, `AgentBridge`.

A snippet references the project's compiled assemblies, so it sees public game code directly. For private members use `Kit.Get`, `Kit.Set` and `Kit.Call`.

A domain reload ends a running routine (the result says `interrupted`). Enter Play mode first, then send the routine.

### Kit

| Call | What it does |
|---|---|
| `Kit.Find(query)`, `Kit.Matches(query)` | Scene objects by name or path end; active and exact matches first. |
| `Kit.Active(query)` | Is it active in the hierarchy. |
| `Kit.Texts()`, `Kit.HasText(part)`, `Kit.TextOf(go)` | Visible text (legacy UI Text and TextMeshPro). |
| `Kit.Clickables()`, `Kit.Tap(target)` | What can be clicked; click it. |
| `Kit.State()`, `Kit.Dump(root, depth)` | The same text as the `state` and `dump` commands. |
| `Kit.Until(cond, timeout, what)`, `Kit.Seconds(s)`, `Kit.Condition("active:X")` | Waiting. |
| `Kit.TimeScale(x)`, `Kit.Shot(path)` | Time and capture. |
| `Kit.TypeOf(name)`, `Kit.Object(typeName)` | A type by full or short name; the first live object of a type. |
| `Kit.Call("Type.Method", args)`, `Kit.Call(obj, "Method", args)` | Call any method, any visibility. |
| `Kit.Get(obj, "member")`, `Kit.Set(obj, "member", value)` | Read and write any field or property; pass a `Type` for statics. |
| `Kit.Result(value)`, `Kit.Log(line)` | What the command returns; a line in its log. |

## Scripts in the project

| Command | What it does |
|---|---|
| `execute Namespace.Type.Method [arg] [--settle S]` | Calls a public static method that already exists in the project, returns its value, log lines and exception. A method that would close the editor is refused. |
| `run-tests EditMode\|PlayMode` | Options: `--filter REGEX`, `--test FULL.NAME`, `--assembly NAME`, `--category C`, `--env KEY=VALUE`, `--hide-debug-console`. Totals, each failure with its message, and an NUnit XML in `AgentBridge/results/`. |
| `result ID` | Prints the result of an earlier command (after a client timeout). |

## The tool teaches, and learns

The client prints a `tip:` line when it sees an expensive habit, on the very call where it happens, so an agent that has read no instructions is still corrected:

- a compile that included a new script not known to git: use `run` instead of a driver script;
- three screenshots in 90 seconds: use `state` or `wait`;
- the same `execute`, `run` or check five times in a minute: wait inside the editor in one call.

| Command | What it does |
|---|---|
| `feedback "text"` | One line from an agent about what was slow, missing, wrong or confusing. Saved in `AgentBridge/feedback.log` and `~/.config/unity-bridge/feedback.log`. |
| `report [--days N]` | Per day: commands, editor hours, queued hours, compiles and their average time, median Play entry, the share of work done with `run` and kit commands instead of `execute`, screenshots. Then the habits the tips caught, the slowest commands and the feedback lines. This is the page to read before improving the bridge. |

**Feedback nobody has to give.** Most agents will not write feedback, so the client records what they do instead, in `AgentBridge/misses.log`: every command or flag typed that does not exist (a wish, or a confusing name), every snippet that did not compile with its first error (a missing or confusing API), and every command the editor could not do (a tap that found nothing, a wait that timed out). `report` counts equal cases together and lists the most frequent first.

## Where things are

- `<project>/AgentBridge/inbox`, `outbox`: the command and result files.
- `<project>/AgentBridge/bridge.log`: every command with its duration.
- `<project>/AgentBridge/heartbeat.json`: the editor's status, rewritten every 2 s.
- `<project>/AgentBridge/snippets`: compiled snippets, deleted after a day.

Add `AgentBridge/` to your `.gitignore`.

## Settings

| Setting | Meaning |
|---|---|
| `UNITY_BRIDGE_PROJECT` | The project folder. Otherwise `project` in `~/.config/unity-bridge/config.json`, otherwise the Unity project around the current folder. |
| `UNITY_BRIDGE_APP` | The `Unity.app` to start and whose compiler to use (on Linux, the `Editor` folder that holds `Unity` and `Data`). Default: the version in `ProjectSettings/ProjectVersion.txt` under `/Applications/Unity/Hub/Editor/` (macOS) or `~/Unity/Hub/Editor/` (Linux). |
| `UNITY_BRIDGE_CLIENT` | The name this agent shows in `status` (who holds Play, who sent the last command). Default: the Orca terminal or the current folder, plus the parent process id. |
| `UNITY_BRIDGE_AUTO_RESTART=0` | Never restart a slow editor automatically. |
| `UNITY_BRIDGE_HOLD_IF_RUNNING=name,name` | Do not start or restart the editor while one of these processes runs (also `holdIfRunning` in the config file). |

## Limits

- A modal dialog in the editor stops the bridge until a person closes it; the client says the heartbeat is old.
- Scripts in the project must not change while someone is in Play mode: Unity recompiles and the running game breaks. `run` and the kit commands exist so that this is never needed.
- Loaded snippets stay in memory until the next domain reload.
- macOS, and Linux (tested on Ubuntu with Xvfb and software OpenGL: `open`, `status`, `state`, `run`, `play`, `stop`, `screenshot`, `feedback`, `report`). `restart` on Linux starts the editor from the current shell: if your Unity licence token lives in a keyring session, run it from that session.
