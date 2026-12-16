# Commands

```
unity-bridge <command> [options]
```

Every command takes `--timeout S`, `--json` (the raw result) and `-v` (all log lines and warnings).
Exit codes: 0 ok, 1 failed (compile errors, failed tests, an exception, a wait that timed out), 2 error, 3 editor not running, 4 client timeout, 5 blocked (refused, see the message).

## Editor

| Command | What it does | Typical time |
|---|---|---|
| `status` | Bridge label, compiling, playing (by a human, or which agent started it and when, marked `= YOU` when it is yours), mute, queue, the last command and who sent it, scenes, Game view size, health, current compile errors, and how many errors and warnings the Console holds. Answers at once, even while another command runs. | 0.2 s |
| `console [options]` | The editor's Console as compact text (see below). Answers at once like `status`, also while another command runs and right after a failed compile. | 0.05 s |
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
| `screenshot PATH --camera NAME` | Renders that camera (`main` for the MainCamera) straight into a PNG: no Play mode, no Game view repaint. `--size WxH` (default 1280x720). |
| `screenshot PATH --scene-view` | What the Scene view camera sees, at `--size WxH`. |
| `screenshot PATH --angles LIST [--target OBJECT] [--isolate] [--sheet] [--simulate S]` | Several views around an object or the open scenes (see below). |

## Scene captures without Play mode

`screenshot` with `--camera`, `--scene-view`, `--angles` or `--target` renders a camera into a texture. It needs no Play mode and no GPU: it works on software OpenGL under Xvfb. Every image is checked, and the line for each file gives its brightness, contrast and how much of it differs from the corner pixel; an image that is all black or one flat color fails the command (exit 1), so an agent never reports an empty picture as proof.

```
unity-bridge screenshot /abs/hero.png --target Assets/Prefabs/Hero.prefab --angles front,side,top,iso --sheet
  front: /abs/hero_front.png (640x640, brightness 85, contrast 13.5, 12% differs from the corner)
  ...
  sheet: /abs/hero_sheet.png (1292x1356, ...)
```

- `--angles`: `front`, `back`, `left`, `right` (`side` = right), `top`, `bottom`, `iso` (45 degrees round, 30 up), `all` (front, back, left, right, top, iso), or `AZIMUTH/ELEVATION` in degrees (`30/20`). One angle writes PATH itself; several write `PATH_front.png` and so on.
- `--target`: a scene object (name or path end, as `tap`) or a prefab or model path. The camera frames its renderers. Front is the side the object faces (its +Z). Without a target the views frame every renderer of the open scenes, front seen from -Z like a default camera.
- `--isolate`: render a copy of the target alone in a preview scene, with neutral light and background. A prefab path is always isolated. The open scene is never changed.
- `--sheet`: also one labelled contact sheet, `PATH_sheet.png`.
- `--simulate S`: simulate the target's particle systems S seconds first (to judge VFX without Play mode); the view frames the live particles.
- `--size WxH`: each view, default 640x640.
- In context (not isolated) the camera copies the main camera (clear color, culling mask, the render pipeline's camera data), so the scene looks as in the game.
- A flat target (a ground plane, a sprite) seen from front or the sides is edge-on and fails as "one flat color"; use `top` or `iso`.

## Console

```
unity-bridge console [--type error,warning,log|all] [--tail N] [--since MARK|HH:MM|5m] [--grep TEXT] [--full] [--clear]
unity-bridge console --mark NAME
```

Reads what the editor's Console window holds since its last clear (compile errors included), with the Console's own collapse, level and search toggles switched off while reading. Equal entries are counted once (`x12`) and listed by their last time, oldest first; each shows its first lines and one stack frame, the first one in game or plugin code. The bridge's own lines are left out.

```
console: ok in 0.0 s: 6 error(s), 1 warning(s), 1 log(s) since marker before-test; showing 3 of 3 distinct (7 entries: errors and warnings)
  [error x5 19:22:04] enemy spawn failed: slot 3
      at Game.Spawner:Spawn (Assets/Scripts/Spawner.cs:42)
  [exception 19:22:04] NullReferenceException: Object reference not set to an instance of an object
      at Game.Hero:Update (Assets/Scripts/Hero.cs:17)
  [compile 19:22:45] Assets/Scripts/Broken.cs(1,55): error CS1002: ; expected
```

| Option | Meaning |
|---|---|
| `--type` | `error` (compile errors, exceptions, errors and asserts), `warning`, `log`, `exception`, `assert`, `compile`, `all`; join with commas. Default `error,warning`. |
| `--tail N` (`--count N`) | The last N distinct entries, default 30. |
| `--since` | After a marker made with `console --mark NAME`, after a clock time (`14:05`, `14:05:30`, today), or for an age (`90s`, `5m`, `2h`). |
| `--grep TEXT` | Only entries whose text or file contains TEXT (case ignored). |
| `--full` | The whole message and stack trace of each entry. |
| `--clear` | Clears the Console after reading (compile errors stay while they are real). |
| `--mark NAME` | Puts a marker line in the Console and returns; the cheap way to see only what one step logged. |

`--json` gives every entry with type, message, location, file, line, count and time.

## Edit what the Inspector shows

```
unity-bridge get OBJECT [Component[.field]] [--depth N]
unity-bridge set OBJECT Component.field VALUE [--save]
unity-bridge add-component OBJECT TYPE [--save]
unity-bridge remove-component OBJECT TYPE [--save]
```

They read and write serialized fields through `SerializedObject`, as the Inspector does, so a change gets Undo, prefab-instance overrides and the dirty flag like a person's edit.

- **OBJECT**: a scene object by name or path end (as `tap`; `NAME#N` picks the Nth of several equal ones, in hierarchy order), `Assets/X.prefab` or `Assets/X.prefab:Child/Path` for an object inside a prefab asset, or any other asset path (`Assets/Data/Hero.asset`, a ScriptableObject; `Assets/X.asset:SubName` for a sub-asset). A setter refuses an ambiguous name and lists the matches.
- **Field**: `Component.field.sub`. The component is its type name (a base type works too: `Collider`; `Rigidbody#1` for the second). Field names are forgiving: `mass` finds `m_Mass`, `fieldOfView` finds `field of view`, `position` and `rotation` on a Transform are the local ones, `list[2]` is `list.Array.data[2]`, `list.size` the length. For an asset the field comes first (`hp`, or `HeroConfig.hp`). A wrong name lists the fields there are.
- **VALUE**: numbers, `true`/`false`, text, enum names (or numbers), `x,y,z` vectors, `#RRGGBB[AA]` or `r,g,b[,a]` colors, `x,y,z` Euler degrees for a rotation, layer names for a mask, `null`, an asset path for a reference (`Assets/M.mat`, `Assets/A.png:SpriteName`), or an object in the same scene or prefab. A struct or list as a whole is refused with the names of its parts.
- **Saving**: prefab and asset edits are saved at once (the prefab is opened, changed, saved and closed). A scene edit stays unsaved unless `--save`; `--save` refuses a scene that had unsaved changes before (maybe a person's work) unless `--force`. Discard unsaved scene edits with `open-scene PATH --force` (or Undo). In Play mode a scene edit lives until Play ends.
- `get OBJECT` lists the components and children; `get OBJECT Component` every visible field with its type and value; `get OBJECT Component.field` one field with its parts.
- Anything bigger (create objects, wire many fields, instantiate prefabs) is one `run` snippet; `Kit.SetField`, `Kit.GetField` and `Kit.EditPrefab` give snippets the same behaviour.
- Reverting a saved scene file outside the editor (git) while that scene is open makes Unity ask "reload the scene?" in a dialog that blocks the bridge until someone answers; open another scene first.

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
| `Kit.SceneShot(path, angles:, target:, camera:, sceneView:, width:, height:, sheet:, isolate:, simulate:)` | The same captures as `screenshot --camera/--angles`, without yield; returns the PNG paths, throws on an empty image. |
| `Kit.Console(types, tail, since, grep, full)` | The `console` text. |
| `Kit.GetField(obj, "field")`, `Kit.SetField(obj, "field", "value")` | Serialized fields as `get` and `set` see them, with Undo and the dirty flag. |
| `Kit.EditPrefab("Assets/X.prefab", root => ...)` | Opens a prefab asset, runs the code, saves and closes it (closes without saving if the code throws). |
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
| `feedback [--area editor\|device\|suite\|view\|docs\|other] "text"` | One line from an agent about what was slow, missing, wrong or confusing. Works in any folder. Saved in `~/.config/unity-bridge/feedback.log`, and in `AgentBridge/feedback.log` when run inside a project. **Agents: write one line whenever the bridge cost you time.** |
| `feedback --list [--days N] [--area A]` | Reads the lines back. |
| `report [--days N]` | Per day: commands, editor hours, queued hours, compiles and their average time, median Play entry, the share of work done with `run` and kit commands instead of `execute`, screenshots. Then the habits the tips caught, the slowest commands and the feedback lines. This is the page to read before improving the bridge. |

**Feedback nobody has to give.** Most agents will not write feedback, so the client records what they do instead, in `AgentBridge/misses.log`: every command or flag typed that does not exist (a wish, or a confusing name), every snippet that did not compile with its first error (a missing or confusing API), and every command the editor could not do (a tap that found nothing, a wait that timed out). `report` counts equal cases together and lists the most frequent first.

## Devices, suites and the lanes view

```
unity-bridge device [--serial S] [--port P] COMMAND     # a dev build on an emulator or phone, or Play mode
unity-bridge device run FILE.steps [--rows A1] [--out DIR] [--logcat FILE]
unity-bridge device lint FILE.steps...
unity-bridge suite plan [--lanes L1,L2,L3] [--schedule static|steal|both]     # dry run, no device
unity-bridge suite run --builds builds.json --out DIR [--schedule steal] [--avds L1=AVD,...] [--snapshot NAME] [--port-base N]
unity-bridge suite validate scenarios.json DIR/results.json
unity-bridge lanes view --plan scenarios.json --out DIR [--grid 4x1|2x2] [--open]
unity-bridge --version | -V | version
```

`device` speaks the game's DeviceBridge (one JSON line per request on 127.0.0.1:47800, forwarded with adb): state,
taps, waits, log, events, account, screenshots, and adb verbs (kill, launch, type, key, net, logcat, screencap, boot and
snapshots) that also work on release builds. A `devbridge` link to `unity-bridge` behaves as the old game-repo CLI.
adb is found by `--adb-path`, `$ADB`, the Android SDK (`$ANDROID_HOME`, `$ANDROID_SDK_ROOT`, the macOS and Linux defaults), then PATH. A host port that another device already forwards is never taken: use `--port N` (device) or `--port-base N` (suite run).
`suite` runs a release suite (`suites/release-104/`) over N emulators; a failed row leaves `fail_bundle.json` next to its
log. `lanes view` is one local page with the live screens of up to four lanes and their status lines. Full help:
`unity-bridge device --help`, `unity-bridge suite --help`; design and status: [ITERATION_2.md](ITERATION_2.md).

**Which project.** `--project PATH`, then `UNITY_BRIDGE_PROJECT`, then the project around the current folder, then the
config default. The default is never used to start an editor, and is refused while editors on other projects run.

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
- macOS, and Linux (tested on Ubuntu with Xvfb and software OpenGL: `open`, `status`, `state`, `run`, `play`, `stop`, `screenshot` with every source, `console`, `get`, `set`, `add-component`, `remove-component`, `feedback`, `report`).
- `screenshot --camera/--angles` renders cameras, not the UI: a Screen Space Overlay canvas is not in those images (the Game view screenshot has it).
- The Console is read through Unity's internal `LogEntries` API; a future Unity version may change it (the command then says so). `restart` on Linux starts the editor from the current shell: if your Unity licence token lives in a keyring session, run it from that session.
