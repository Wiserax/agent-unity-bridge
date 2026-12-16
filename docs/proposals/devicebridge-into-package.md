# Proposal: the DeviceBridge C# moves into the bridge's Unity package (after 1.0.4)

Status: design. Nothing in the game repo changes before the release.

## Today

- Game repo `Assets/Scripts/Dev/DeviceBridge/` (9 files) and `Assets/Scripts/Dev/GameStateProbe.cs`: the TCP port 47800,
  commands, UI taps, log, events, account, sounds, the fast smoke verbs.
- Game repo `Tools/devbridge/`: the Rust CLI, now `unity-bridge device` (a `devbridge` link to `unity-bridge` behaves as
  the old CLI, so `two_players.py` and old notes keep working).
- `Assets/Scripts/Editor/Tests/DeviceBridgeReleaseExclusionTests.cs`: the release guard.

## Split

| part | goes to | why |
|---|---|---|
| server, protocol, `ping`, `state`, `wait`, `tap`, `clickables`, `texts`, `log`, `log_mark`, `shot`, `events` store | `unity/` package, `Runtime/DeviceBridge/`, its own asmdef with `defineConstraints: UNITY_EDITOR \|\| DEVELOPMENT_BUILD` | generic Unity, useful to every project; the asmdef constraint drops the whole assembly from release players (stronger than per-file `#if`) |
| a registration API: `DeviceBridge.Register("dump", handler)`, `DeviceBridge.Probe("phase", () => ...)`, `DeviceBridge.Event(name, props)` | package | the game adds its verbs without forking the server |
| `DeviceBridgeSmoke` (cheats, gacha, hero, style, pick), `DeviceBridgeAccount`, `GameStateProbe`, game events | stays in the game, `Assets/Scripts/Dev/`, registers through the API | game types (VContainer, FishNet, UGS) |
| the release exclusion test | package test plus the game's copy for its own files | both sides keep the guarantee |

## Steps

1. Package: add the runtime assembly with the generic half and the registration API; protocol unchanged (same JSON
   lines, same port range 47800-47810), so the CLI needs nothing.
2. Game branch after the release: delete the generic files, register the game verbs, bump the package in the manifest
   (the manifest change is for the owner to commit, AGENTS.md forbids agents to commit it).
3. Run suite 104 static on the Mac with the new build: results must equal the previous run's statuses.
4. Delete `Tools/devbridge` from the game repo, keep a README pointing to `unity-bridge device`.
